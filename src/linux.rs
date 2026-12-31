pub(super) mod notifications;
pub(super) mod settings;
pub(super) mod window_tabs;

use crate::{run, servers, tailnet};
use std::{
    env, fs, io,
    os::unix::fs::DirBuilderExt,
    path::PathBuf,
    time::{Duration, Instant},
};

pub(super) struct Platform {
    data: PathBuf,
    pub(super) config: PathBuf,
}

impl Platform {
    fn new() -> io::Result<Self> {
        Ok(Self {
            data: user_directory("XDG_DATA_HOME", ".local/share")?,
            config: user_directory("XDG_CONFIG_HOME", ".config")?,
        })
    }

    pub(super) fn internal_data_path(&self) -> Option<PathBuf> {
        Some(self.data.clone())
    }
}

fn user_directory(variable: &str, fallback: &str) -> io::Result<PathBuf> {
    let base = env::var_os(variable)
        .map(PathBuf::from)
        .filter(|path| path.is_absolute())
        .or_else(|| env::var_os("HOME").map(|home| PathBuf::from(home).join(fallback)))
        .ok_or_else(|| io::Error::other("Orb could not locate your home directory"))?;
    let directory = base.join("orb");
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&directory)?;
    Ok(directory)
}

pub fn run_linux() -> Result<(), Box<dyn std::error::Error>> {
    use eframe::egui::{IconData, ViewportBuilder};

    let icon = image::load_from_memory(include_bytes!(
        "../android/res/mipmap-xxxhdpi/ic_launcher.png"
    ))?
    .into_rgba8();
    let (width, height) = icon.dimensions();
    let viewport = ViewportBuilder::default()
        .with_app_id("orb")
        .with_decorations(false)
        .with_inner_size([1160.0, 760.0])
        .with_min_inner_size([740.0, 440.0])
        .with_icon(IconData {
            rgba: icon.into_raw(),
            width,
            height,
        });
    run(
        Platform::new()?,
        eframe::NativeOptions {
            viewport,
            ..Default::default()
        },
    )?;
    Ok(())
}

pub fn check_tailnet() -> io::Result<()> {
    let platform = Platform::new()?;
    if !platform.data.join("tailnet-enabled").is_file() {
        return Err(io::Error::other(
            "Connect Orb in Settings → Tailscale first",
        ));
    }
    let mut tailnet = tailnet::Tailnet::new(&platform);
    let ctx = eframe::egui::Context::default();
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        tailnet.poll(&ctx, &platform, true);
        if tailnet.connected() {
            let count = servers::peer_snapshot().unwrap_or_default().len();
            println!("Orb Tailscale connected. {count} peers available.");
            return Ok(());
        }
        match tailnet.state() {
            tailnet::State::Login => {
                return Err(io::Error::other(
                    "Sign in to Orb’s Tailscale device in Settings",
                ));
            }
            tailnet::State::Approval => {
                return Err(io::Error::other("Approve Orb’s Tailscale device"));
            }
            _ => {}
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    Err(io::Error::other(
        "Orb’s dedicated Tailscale device is not connected",
    ))
}
