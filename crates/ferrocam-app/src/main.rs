//! FerroCam: a camera app with live flips, rotation, zoom and pan that also
//! feeds Discord through the FerroCam virtual camera.

mod install;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Run,
    Install,
    Uninstall,
}

/// First argument decides the mode; anything unknown just runs the app.
pub fn parse_args(args: &[String]) -> Mode {
    match args.first().map(String::as_str) {
        Some("--install") => Mode::Install,
        Some("--uninstall") => Mode::Uninstall,
        _ => Mode::Run,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match parse_args(&args) {
        mode @ (Mode::Install | Mode::Uninstall) => std::process::exit(install::run(mode)),
        Mode::Run => eprintln!(
            "FerroCam: the camera window arrives in a later step; use --install or --uninstall."
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn parse_args_modes() {
        assert_eq!(parse_args(&args(&[])), Mode::Run);
        assert_eq!(parse_args(&args(&["--install"])), Mode::Install);
        assert_eq!(parse_args(&args(&["--uninstall"])), Mode::Uninstall);
        assert_eq!(parse_args(&args(&["--bogus"])), Mode::Run);
    }
}
