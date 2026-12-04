//! Forge's language services, each of which can be switched off in settings (`"services"`).
//!
//! A service that is off does not exist: no panel, package manager, commands, offers, Dashboard
//! section, scans or version selection. Zed's own language support is not part of this.
//!
//! The choice is read once, at startup, because processes already running keep what they were
//! given. A change applies after a reload, which restarts the app.

use std::sync::OnceLock;

use gpui::App;
use settings::{RegisterSetting, Settings};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Service {
    Node,
    DotNet,
    Python,
    Rust,
}

/// The `"services"` settings: which services are wanted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, RegisterSetting)]
pub struct ServicesSettings {
    pub node: bool,
    pub dotnet: bool,
    pub python: bool,
    pub rust: bool,
}

impl ServicesSettings {
    pub fn includes(&self, service: Service) -> bool {
        match service {
            Service::Node => self.node,
            Service::DotNet => self.dotnet,
            Service::Python => self.python,
            Service::Rust => self.rust,
        }
    }
}

impl Settings for ServicesSettings {
    fn from_settings(content: &settings::SettingsContent) -> Self {
        let services = content.services.as_ref().unwrap();
        Self {
            node: services.node.unwrap(),
            dotnet: services.dotnet.unwrap(),
            python: services.python.unwrap(),
            rust: services.rust.unwrap(),
        }
    }
}

static AT_START: OnceLock<ServicesSettings> = OnceLock::new();

/// Fixes which services this run of the app has. Call once the user's settings are loaded and
/// before any service starts.
pub fn init(cx: &mut App) {
    let wanted = *ServicesSettings::get_global(cx);
    if AT_START.set(wanted).is_ok() {
        log::info!("forge_services: {wanted:?}");
    }
}

/// Whether this run of the app has `service`. Every service, before [`init`] (as in tests).
pub fn enabled(service: Service) -> bool {
    AT_START
        .get()
        .is_none_or(|services| services.includes(service))
}

/// Whether the settings now ask for something else than this run started with.
pub fn reload_pending(cx: &App) -> bool {
    AT_START
        .get()
        .is_some_and(|started| started != ServicesSettings::get_global(cx))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_service_exists_before_the_app_has_read_its_settings() {
        for service in [
            Service::Node,
            Service::DotNet,
            Service::Python,
            Service::Rust,
        ] {
            assert!(enabled(service));
        }
    }

    #[test]
    fn each_switch_is_its_own() {
        let only_python = ServicesSettings {
            node: false,
            dotnet: false,
            python: true,
            rust: false,
        };
        assert!(only_python.includes(Service::Python));
        for service in [Service::Node, Service::DotNet, Service::Rust] {
            assert!(!only_python.includes(service));
        }
    }
}
