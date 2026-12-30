#[cfg(target_os = "linux")]
fn main() -> Result<(), Box<dyn std::error::Error>> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--check-tailnet")) {
        orb_app::check_tailnet()?;
    } else {
        orb_app::run_linux()?;
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
fn main() {}
