# Contributing to Mentenaz Forge Super

Thank you for wanting to help. Forge Super is a personal fork of
[Zed](https://github.com/zed-industries/zed), looked after by one person, so
reviews can take a while. It is not affiliated with Zed Industries: please do
not take problems with this fork to them.

## Ask a question

Ask in [Discussions](https://github.com/mentenaz/mentenaz.Forge.Super/discussions).
Keep issues for bugs and feature requests.

## Report a bug

[Open an issue](https://github.com/mentenaz/mentenaz.Forge.Super/issues) with:

- your operating system, and the version from **About**;
- the steps that make it happen, and what you expected instead;
- a screenshot or screen recording if you can;
- the relevant part of the log. It is in
  `%LOCALAPPDATA%\ForgeSuper\logs\ForgeSuper.log` on Windows. Check it for
  anything private before you paste it.

If the same thing happens in plain Zed, it is probably Zed's to fix.

## Suggest a feature

Open an issue and describe what you are trying to do. Please do this before
writing a large change, so that nobody builds something that will not be merged.

## Build and test

Set up your machine with the guide for
[Windows](docs/src/development/windows.md),
[Linux](docs/src/development/linux.md) or
[macOS](docs/src/development/macos.md). Windows is where Forge Super is
developed and tested most.

On Windows, build and run a copy that leaves an installed Forge alone:

```powershell
.\script\run-isolated.ps1
```

Run the tests for the crates this fork adds:

```powershell
.\script\test-fork-crates.ps1
```

If you changed one of Zed's own crates, run its tests as well, for example
`cargo test -p workspace`.

## Open a pull request

- Keep it to one thing.
- Build it and try it yourself first, and say how you tested it.
- Add a screenshot or recording for anything you can see.
- Add a test where the behaviour can be tested.
- Format only the files you changed. Much of the code is Zed's, and
  reformatting it makes later merges from Zed harder.
- Keep changes to Zed's own crates small, for the same reason. New features
  belong in their own crate where they can.

Using AI tools is fine. Read and understand everything you send, and write the
description so that a person can follow it.

## Licence

There is no contributor licence agreement to sign. By sending a change you
agree that it is under the same licence as the code it changes: see
[LICENSE-GPL](LICENSE-GPL) and [LICENSE-APACHE](LICENSE-APACHE), and the
licence file in the crate where there is one.

Everyone taking part is expected to follow the
[Code of Conduct](CODE_OF_CONDUCT.md).
