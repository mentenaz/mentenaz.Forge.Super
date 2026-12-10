use std::{
    collections::VecDeque,
    rc::Rc,
    sync::{
        Arc, Mutex, OnceLock,
        atomic::{AtomicBool, AtomicPtr, Ordering},
    },
    thread,
    time::Duration,
};

use super::touch::{AndroidPointer, AndroidTouchTracker};
use gpui::{App, Application, AssetSource, Platform, PlatformInput, TouchPhase};
use ndk::native_window::NativeWindow;
use scheduler::Instant;

use super::{dispatcher::AndroidDispatcher, keyboard::TextEvent, platform::AndroidPlatform};

type Launch = Box<dyn FnOnce(&mut App) + 'static>;

enum Command {
    SurfaceCreated {
        window: NativeWindow,
        width: i32,
        height: i32,
        density_dpi: i32,
    },
    SurfaceDestroyed,
    Text(TextEvent),
    Touch {
        action: u32,
        action_index: usize,
        pointers: Vec<AndroidPointer>,
        /// When the touch was posted, i.e. when the Java UI thread received
        /// it. Not when the render thread drained the queue.
        at: Instant,
    },
}

static COMMANDS: OnceLock<Mutex<VecDeque<Command>>> = OnceLock::new();
static STARTED: OnceLock<()> = OnceLock::new();
static SURFACE_RELEASED: AtomicBool = AtomicBool::new(true);
static CURRENT_SURFACE: AtomicPtr<ndk_sys::ANativeWindow> = AtomicPtr::new(std::ptr::null_mut());
static RENDER_LOOPER: AtomicPtr<ndk_sys::ALooper> = AtomicPtr::new(std::ptr::null_mut());

fn commands() -> &'static Mutex<VecDeque<Command>> {
    COMMANDS.get_or_init(|| Mutex::new(VecDeque::new()))
}

fn post(command: Command) {
    let queued = {
        let mut queue = commands()
            .lock()
            .expect("Android host command queue poisoned");
        queue.push_back(command);
        queue.len() == 1
    };

    // The render thread sleeps in `ALooper_pollOnce` between frames. Without a
    // wakeup a touch would wait out the whole poll timeout before it is even
    // seen, and by then a frame's worth of movement has piled up in the queue.
    // Waking on the transition from empty to non-empty keeps input latency at
    // "as soon as the render thread can run" instead of "up to 16ms later".
    if queued {
        let looper = RENDER_LOOPER.load(Ordering::Acquire);
        if !looper.is_null() {
            unsafe {
                ndk_sys::ALooper_wake(looper);
            }
        }
    }
}

pub fn start<F>(assets: impl AssetSource + Send, launch: F)
where
    F: FnOnce(&mut App) + Send + 'static,
{
    if STARTED.set(()).is_err() {
        return;
    }

    thread::Builder::new()
        .name("gpui-android-render".into())
        .spawn(move || render_thread(assets, Box::new(launch)))
        .expect("Failed to start GPUI Android render thread");
}

fn render_thread(assets: impl AssetSource, launch: Launch) {
    let mut assets = Some(assets);
    let looper = unsafe { ndk_sys::ALooper_prepare(0) };

    assert!(
        !looper.is_null(),
        "ALooper_prepare failed on GPUI render thread"
    );
    RENDER_LOOPER.store(looper, Ordering::Release);

    log::info!("GPUI Android render thread started");

    let dispatcher = AndroidDispatcher::new();

    let mut platform: Option<Rc<AndroidPlatform>> = None;
    let mut touch_tracker = AndroidTouchTracker::default();
    let mut application_handle = None;
    let mut launch = Some(launch);
    // Rolling per-window frame stats. A frame over a couple of vsync periods
    // is what lets a batch of touch moves pile up and makes a drag look like it
    // teleports, so surface it at info level instead of making people guess.
    let mut stats_started = Instant::now();
    let mut slow_frames = 0u32;
    let mut worst_frame_ms = 0f32;

    loop {
        let frame_started = Instant::now();
        let pending: Vec<Command> = commands()
            .lock()
            .expect("Android host command queue poisoned")
            .drain(..)
            .collect();
        let pending_count = pending.len();

        for command in pending {
            match command {
                Command::SurfaceCreated {
                    window,
                    width,
                    height,
                    density_dpi,
                } => {
                    SURFACE_RELEASED.store(false, Ordering::Release);
                    let incoming = window.ptr().as_ptr();

                    if let Some(existing) = platform.as_ref() {
                        if CURRENT_SURFACE.load(Ordering::Acquire) == incoming {
                            existing.resize_surface(width, height);
                            existing.update_display(width, height, density_dpi);
                            SURFACE_RELEASED.store(true, Ordering::Release);
                            continue;
                        }

                        match existing.attach_surface(window, width, height) {
                            Ok(()) => {
                                existing.update_display(width, height, density_dpi);
                                CURRENT_SURFACE.store(incoming, Ordering::Release);
                                SURFACE_RELEASED.store(true, Ordering::Release);
                            }
                            Err(error) => {
                                log::error!("Android surface reattach failed: {error:#}");
                                SURFACE_RELEASED.store(true, Ordering::Release);
                            }
                        }
                        continue;
                    }

                    let created =
                        AndroidPlatform::new(dispatcher.clone(), width, height, density_dpi);

                    match created.attach_surface(window, width, height) {
                        Ok(()) => {
                            let platform_rc = Rc::new(created);
                            let gpui_platform: Rc<dyn Platform> = platform_rc.clone();

                            let application = Application::with_platform(gpui_platform)
                                .with_assets(assets.take().expect("assets already consumed"))
                                // Remote images (e.g. Avatar's `.src(url)`) need this; without
                                // it every request fails against the default NullHttpClient.
                                .with_http_client(Arc::new(reqwest_client::ReqwestClient::new()));

                            let handle = application
                                .run_embedded(launch.take().expect("GPUI launch already consumed"));

                            application_handle = Some(handle);
                            CURRENT_SURFACE.store(incoming, Ordering::Release);
                            platform = Some(platform_rc);

                            log::info!("GPUI Android application launched");
                        }
                        Err(error) => {
                            log::error!("Initial Android surface attach failed: {error:#}");
                            SURFACE_RELEASED.store(true, Ordering::Release);
                        }
                    }
                }

                Command::SurfaceDestroyed => {
                    if let Some(platform) = platform.as_ref() {
                        let events = touch_tracker.process(
                            super::touch::ACTION_CANCEL,
                            0,
                            &[],
                            platform.scale_factor(),
                            Instant::now(),
                        );

                        for event in events {
                            platform.dispatch_input(event);
                        }

                        platform.detach_surface();
                    }

                    CURRENT_SURFACE.store(std::ptr::null_mut(), Ordering::Release);
                    SURFACE_RELEASED.store(true, Ordering::Release);
                }

                Command::Touch {
                    action,
                    action_index,
                    pointers,
                    at,
                } => {
                    if let Some(platform) = platform.as_ref() {
                        let events = touch_tracker.process(
                            action,
                            action_index,
                            &pointers,
                            platform.scale_factor(),
                            at,
                        );

                        for event in events {
                            let released = match &event {
                                PlatformInput::Touch(touch) if touch.phase == TouchPhase::Ended => {
                                    Some(touch.position)
                                }
                                _ => None,
                            };
                            platform.dispatch_input(event);
                            if let Some(position) = released {
                                platform.tapped(position);
                            }
                        }
                    }
                }

                Command::Text(event) => {
                    if let Some(platform) = platform.as_ref() {
                        platform.handle_text(event);
                    }
                }
            }
        }

        dispatcher.tick();
        dispatcher.flush_main_thread_tasks();

        if let Some(platform) = platform.as_ref() {
            platform.request_frame();
        }

        let frame_ms = frame_started.elapsed().as_secs_f32() * 1000.;
        if frame_ms > 32. {
            slow_frames += 1;
            worst_frame_ms = worst_frame_ms.max(frame_ms);
        }
        if stats_started.elapsed() >= Duration::from_secs(2) {
            if slow_frames > 0 {
                log::info!(
                    "frame stats: {slow_frames} frame(s) over 32ms in the last 2s, \
                     worst {worst_frame_ms:.1}ms, last had {pending_count} queued command(s)"
                );
            }
            stats_started = Instant::now();
            slow_frames = 0;
            worst_frame_ms = 0.;
        }

        unsafe {
            ndk_sys::ALooper_pollOnce(
                16,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
        }

        // Keep the GPUI ApplicationHandle alive for the lifetime of this thread.
        let _ = &application_handle;
    }
}

pub fn surface_created(window: NativeWindow, width: i32, height: i32, density_dpi: i32) {
    post(Command::SurfaceCreated {
        window,
        width,
        height,
        density_dpi,
    });
}

pub fn surface_destroyed() -> bool {
    SURFACE_RELEASED.store(false, Ordering::Release);
    post(Command::SurfaceDestroyed);

    let deadline = Instant::now() + Duration::from_secs(2);

    while !SURFACE_RELEASED.load(Ordering::Acquire) {
        if Instant::now() >= deadline {
            log::error!("Timed out waiting for Android surface release");
            return false;
        }

        thread::sleep(Duration::from_micros(200));
    }

    true
}

/// Queue Android motion-event data for processing on the GPUI render thread.
pub fn motion_event(action: u32, action_index: usize, pointers: Vec<AndroidPointer>) {
    // Timestamp before taking the queue lock: this runs on the Java UI thread
    // the moment the touch is delivered, which is the closest thing to the
    // hardware sample time that a queued platform can offer. The render thread
    // may not drain this for a whole frame, and that delay must not be counted
    // as time the finger spent moving.
    let at = Instant::now();
    post(Command::Touch {
        action,
        action_index,
        pointers,
        at,
    });
}

/// Queue keyboard input for processing on the GPUI render thread.
pub fn text_event(event: TextEvent) {
    post(Command::Text(event));
}
