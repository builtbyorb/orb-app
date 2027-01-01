#![cfg(any(target_os = "android", target_os = "linux"))]

#[cfg(target_os = "android")]
mod composer_input;
mod desktops;
mod home;
#[cfg(target_os = "linux")]
mod linux;
mod projects;
mod servers;
mod ssh_identity;
mod ssh_key_card;
mod tailnet;

#[cfg(target_os = "android")]
use eframe::egui::Button;
use eframe::egui::{
    self, Align, Align2, Color32, Frame, Id, Key, Layout, Modifiers, Rect, Sense, Stroke,
    StrokeKind, TextEdit, Ui, UiBuilder, pos2, vec2,
};
#[cfg(target_os = "android")]
use jni::{
    jni_sig, jni_str,
    objects::{JObject, JString},
};
#[cfg(target_os = "linux")]
use linux::Platform as OrbPlatform;
#[cfg(target_os = "linux")]
pub use linux::{check_tailnet, run_linux};
#[cfg(target_os = "android")]
use semver::Version;
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};
#[cfg(target_os = "android")]
use std::{io::Read, sync::mpsc, time::Duration};
#[cfg(target_os = "android")]
use winit::platform::android::activity::AndroidApp as OrbPlatform;

const VERSION: &str = env!("CARGO_PKG_VERSION");
#[cfg(target_os = "android")]
const RELEASES_API: &str = "https://api.github.com/repos/builtbyorb/orb-app/releases/latest";
#[cfg(target_os = "android")]
const DOWNLOAD_BASE: &str = "https://github.com/builtbyorb/orb-app/releases/download";
#[cfg(target_os = "android")]
const APK: &str = "Orb-android-arm64.apk";
const SIDEBAR_ACCENT: Color32 = Color32::from_rgb(255, 193, 142);
const SIDEBAR_TEXT: Color32 = Color32::from_rgb(231, 228, 232);
const SIDEBAR_MUTED: Color32 = Color32::from_rgb(160, 156, 167);

fn install_unicode_fallbacks(ctx: &egui::Context) {
    use egui::FontFamily::{Monospace, Proportional};

    add_fallback_font(
        ctx,
        "Noto Sans",
        egui::FontData::from_static(include_bytes!("fonts/NotoSans-Regular.ttf")),
        [Proportional],
    );
    add_fallback_font(
        ctx,
        "Noto Sans Mono",
        egui::FontData::from_static(include_bytes!("fonts/NotoSansMono-Regular.ttf")),
        [Monospace],
    );
    add_fallback_font(
        ctx,
        "Noto Sans Thai",
        egui::FontData::from_static(include_bytes!("fonts/NotoSansThai-Regular.ttf")),
        [Proportional, Monospace],
    );
    add_fallback_font(
        ctx,
        "Noto Sans Symbols",
        egui::FontData::from_static(include_bytes!("fonts/NotoSansSymbols-Regular.ttf")),
        [Proportional, Monospace],
    );
}

fn add_fallback_font(
    ctx: &egui::Context,
    name: &str,
    data: egui::FontData,
    families: impl IntoIterator<Item = egui::FontFamily>,
) {
    use egui::epaint::text::{FontInsert, FontPriority, InsertFontFamily};

    ctx.add_font(FontInsert::new(
        name,
        data,
        families
            .into_iter()
            .map(|family| InsertFontFamily {
                family,
                priority: FontPriority::Lowest,
            })
            .collect(),
    ));
}

#[cfg(target_os = "android")]
fn install_android_fonts(ctx: &egui::Context) {
    use egui::FontFamily::{Monospace, Proportional};

    for name in [
        "NotoColorEmoji.ttf",
        "NotoColorEmojiFlags.ttf",
        "NotoSansSymbols-Regular-Subsetted.ttf",
        "NotoSansSymbols-Regular-Subsetted2.ttf",
    ] {
        if let Ok(bytes) = fs::read(Path::new("/system/fonts").join(name)) {
            add_fallback_font(
                ctx,
                name,
                egui::FontData::from_owned(bytes),
                [Proportional, Monospace],
            );
        }
    }
}

fn install_copy_icon(ctx: &egui::Context) {
    use egui::epaint::text::{FontPriority, GlyphBitmap, GlyphRasterizer, RasterizedGlyph};

    // CommonMark uses U+1F5D0, which is missing from some Android system fonts.
    ctx.add_glyph_rasterizer(
        GlyphRasterizer::new("orb-copy-icon", |request| {
            if request.cluster != "🗐" {
                return None;
            }
            let outline = [
                "....######..",
                "....#....#..",
                "....#....#..",
                "#######..#..",
                "#.....#..#..",
                "#.....####..",
                "#.....#.....",
                "#.....#.....",
                "#.....#.....",
                "#######.....",
            ];
            let width = request.font_size_px.round().max(10.0) as usize;
            let height = width * outline.len() / outline[0].len();
            let pixels = (0..height)
                .flat_map(|y| (0..width).map(move |x| (x, y)))
                .map(|(x, y)| {
                    let row = outline[y * outline.len() / height].as_bytes();
                    if row[x * row.len() / width] == b'#' {
                        Color32::WHITE
                    } else {
                        Color32::TRANSPARENT
                    }
                })
                .collect();
            Some(RasterizedGlyph {
                bitmap: GlyphBitmap {
                    image: egui::ColorImage::new([width, height], pixels),
                    offset_px: vec2(0.0, -(height as f32)),
                    is_color: false,
                },
                advance_px: width as f32,
            })
        })
        .with_priority(FontPriority::Highest),
    );
}

#[derive(Deserialize)]
#[cfg(target_os = "android")]
struct Release {
    tag_name: String,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
#[cfg(target_os = "android")]
struct Asset {
    name: String,
    browser_download_url: String,
    digest: Option<String>,
    size: i64,
}

#[cfg(target_os = "android")]
enum Update {
    Idle,
    Checking(mpsc::Receiver<Update>),
    Current,
    Available {
        version: Version,
        url: String,
        sha256: String,
        size: i64,
    },
    Installing(String),
    Failed(String),
}

#[cfg(target_os = "android")]
fn check_update() -> Update {
    let agent = ureq::AgentBuilder::new()
        .timeout(Duration::from_secs(12))
        .redirects(0)
        .build();
    let response = match agent
        .get(RELEASES_API)
        .set("Accept", "application/vnd.github+json")
        .set("User-Agent", concat!("Orb/", env!("CARGO_PKG_VERSION")))
        .call()
    {
        Ok(response) => response,
        Err(ureq::Error::Status(404, _)) => {
            return Update::Failed("No release is published yet.".into());
        }
        Err(_) => return Update::Failed("Couldn’t check GitHub. Try again.".into()),
    };
    parse_latest_release(response.into_reader().take(512 * 1024))
}

#[cfg(target_os = "android")]
fn parse_latest_release(reader: impl Read) -> Update {
    let Ok(release) = serde_json::from_reader::<_, Release>(reader) else {
        return Update::Failed("GitHub returned an invalid release.".into());
    };
    let Some(version) = release
        .tag_name
        .strip_prefix('v')
        .and_then(|tag| Version::parse(tag).ok())
    else {
        return Update::Failed("The release has an invalid version.".into());
    };
    if version <= Version::parse(VERSION).expect("Cargo package version is valid") {
        return Update::Current;
    }
    let url = format!("{DOWNLOAD_BASE}/v{version}/{APK}");
    let Some(asset) = release
        .assets
        .into_iter()
        .find(|asset| asset.name == APK && asset.browser_download_url == url && asset.size > 0)
    else {
        return Update::Failed("This release has no Android APK.".into());
    };
    let Some(sha256) = asset
        .digest
        .as_deref()
        .and_then(|digest| digest.strip_prefix("sha256:"))
        .filter(|hex| hex.len() == 64 && hex.bytes().all(|digit| digit.is_ascii_hexdigit()))
    else {
        return Update::Failed("The release has no valid APK checksum.".into());
    };
    Update::Available {
        version,
        url,
        sha256: sha256.into(),
        size: asset.size,
    }
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
pub extern "system" fn Java_io_github_builtbyorb_orb_OrbActivity_00024ReleaseAlerts_releaseToNotify<'local>(
    mut env: jni::EnvUnowned<'local>,
    _: jni::objects::JClass<'local>,
    response: JString<'local>,
) -> JString<'local> {
    env.with_env(|env| -> jni::errors::Result<_> {
        let response = response.try_to_string(env)?;
        match parse_latest_release(response.as_bytes()) {
            Update::Available { version, .. } => env.new_string(format!("v{version}")),
            Update::Current => env.new_string(""),
            _ => Ok(JString::null()),
        }
    })
    .resolve::<jni::errors::ThrowRuntimeExAndDefault>()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Projects,
    Server,
    Desktops,
    #[cfg(target_os = "linux")]
    Notifications,
    Settings,
}

#[derive(Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum SavedPage {
    #[default]
    Home,
    Projects,
    Server(servers::SavedScreen),
    Desktops,
    #[cfg(target_os = "linux")]
    Notifications,
    Settings,
}

fn save_json(path: &Path, data: &impl Serialize) -> io::Result<()> {
    let mut staged = tempfile::NamedTempFile::new_in(path.parent().unwrap_or(Path::new(".")))?;
    serde_json::to_writer(&mut staged, data)?;
    staged.flush()?;
    staged.as_file().sync_all()?;
    staged.persist(path)?;
    Ok(())
}

struct Orb {
    activity: OrbPlatform,
    #[cfg(target_os = "android")]
    update: Update,
    #[cfg(target_os = "linux")]
    linux_settings: linux::settings::Settings,
    #[cfg(target_os = "linux")]
    notifications: linux::notifications::Notifications,
    sidebar_open: bool,
    page: Page,
    page_path: Option<PathBuf>,
    last_page: SavedPage,
    servers: servers::Servers,
    desktops: desktops::Desktops,
    projects: projects::Projects,
    home: home::Home,
    tailnet: tailnet::Tailnet,
    ssh_key: ssh_key_card::SshKeyCard,
    search: String,
}

impl Orb {
    fn remember_page(&mut self) {
        let current = match self.page {
            Page::Home => SavedPage::Home,
            Page::Projects => SavedPage::Projects,
            Page::Server => SavedPage::Server(self.servers.saved_screen()),
            Page::Desktops => SavedPage::Desktops,
            #[cfg(target_os = "linux")]
            Page::Notifications => SavedPage::Notifications,
            Page::Settings => SavedPage::Settings,
        };
        if current != self.last_page {
            if let Some(path) = &self.page_path
                && let Err(error) = save_json(path, &current)
            {
                eprintln!("Orb could not save the current page: {error}");
            }
            self.last_page = current;
        }
    }

    #[cfg(target_os = "android")]
    fn copy_to_android(&self, text: &str) -> jni::errors::Result<bool> {
        let vm = unsafe { jni::JavaVM::from_raw(self.activity.vm_as_ptr().cast()) };
        let raw = self.activity.activity_as_ptr() as jni::sys::jobject;
        vm.attach_current_thread(|env| {
            let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
            let text = env.new_string(text)?;
            env.call_method(
                activity,
                jni_str!("copyOrbText"),
                jni_sig!("(Ljava/lang/String;)Z"),
                &[(&text).into()],
            )?
            .z()
        })
    }

    #[cfg(target_os = "android")]
    fn open_android_link(&self, url: &str) -> jni::errors::Result<()> {
        let vm = unsafe { jni::JavaVM::from_raw(self.activity.vm_as_ptr().cast()) };
        let raw = self.activity.activity_as_ptr() as jni::sys::jobject;
        vm.attach_current_thread(|env| {
            let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
            let url = env.new_string(url)?;
            env.call_method(
                activity,
                jni_str!("openOrbLink"),
                jni_sig!("(Ljava/lang/String;)V"),
                &[(&url).into()],
            )?
            .v()
        })
    }

    #[cfg(target_os = "android")]
    fn start_update(&self, url: &str, sha256: &str, size: i64) -> jni::errors::Result<()> {
        // AndroidApp owns these borrowed JNI references while Orb is running.
        let vm = unsafe { jni::JavaVM::from_raw(self.activity.vm_as_ptr().cast()) };
        let raw = self.activity.activity_as_ptr() as jni::sys::jobject;
        vm.attach_current_thread(|env| {
            let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
            let url = env.new_string(url)?;
            let sha256 = env.new_string(sha256)?;
            env.call_method(
                activity,
                jni_str!("startUpdate"),
                jni_sig!("(Ljava/lang/String;Ljava/lang/String;J)V"),
                &[(&url).into(), (&sha256).into(), size.into()],
            )?
            .v()
        })
    }

    #[cfg(target_os = "android")]
    fn installer_status(&self) -> jni::errors::Result<String> {
        let vm = unsafe { jni::JavaVM::from_raw(self.activity.vm_as_ptr().cast()) };
        let raw = self.activity.activity_as_ptr() as jni::sys::jobject;
        vm.attach_current_thread(|env| {
            let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
            let value = env
                .call_method(
                    activity,
                    jni_str!("updateStatus"),
                    jni_sig!("()Ljava/lang/String;"),
                    &[],
                )?
                .l()?;
            let status = env.cast_local::<JString>(value)?;
            status.try_to_string(env)
        })
    }

    #[cfg(target_os = "android")]
    fn system_bar_insets(&self) -> jni::errors::Result<(f32, f32)> {
        // AndroidApp keeps the VM and this activity reference alive.
        let vm = unsafe { jni::JavaVM::from_raw(self.activity.vm_as_ptr().cast()) };
        let raw = self.activity.activity_as_ptr() as jni::sys::jobject;
        vm.attach_current_thread(|env| {
            let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
            let insets = env
                .call_method(activity, jni_str!("systemBarInsets"), jni_sig!("()J"), &[])?
                .j()?;
            Ok(((insets >> 32) as u32 as f32, insets as u32 as f32))
        })
    }

    #[cfg(target_os = "android")]
    fn visible_window_bottom(&self) -> jni::errors::Result<f32> {
        let vm = unsafe { jni::JavaVM::from_raw(self.activity.vm_as_ptr().cast()) };
        let raw = self.activity.activity_as_ptr() as jni::sys::jobject;
        vm.attach_current_thread(|env| {
            let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
            let bottom = env
                .call_method(
                    activity,
                    jni_str!("visibleWindowBottom"),
                    jni_sig!("()I"),
                    &[],
                )?
                .i()?;
            Ok(bottom as f32)
        })
    }

    fn desktop_viewer(&mut self, ui: &mut Ui, safe: Rect) {
        let Some(viewer) = &mut self.desktops.viewer else {
            return;
        };
        let back_key = ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::BrowserBack));
        if back_key {
            if viewer.fullscreen {
                viewer.fullscreen = false;
            } else {
                self.desktops.viewer = None;
            }
            return;
        }
        if viewer.fullscreen {
            viewer.show(ui, safe);
            return;
        }
        let header = Rect::from_min_size(safe.min, vec2(safe.width(), 62.0));
        ui.painter()
            .rect_filled(header, 0.0, Color32::from_rgb(22, 22, 27));
        let back = Rect::from_center_size(
            pos2(header.left() + 34.0, header.center().y),
            vec2(44.0, 44.0),
        );
        if navigation_button(ui, back, NavigationIcon::Back, "Back to desktops", false) {
            self.desktops.viewer = None;
            return;
        }
        ui.painter().text(
            header.center() - vec2(0.0, 9.0),
            Align2::CENTER_CENTER,
            &viewer.name,
            egui::FontId::proportional(18.0),
            ui.visuals().strong_text_color(),
        );
        ui.painter().text(
            header.center() + vec2(0.0, 13.0),
            Align2::CENTER_CENTER,
            &viewer.host,
            egui::FontId::proportional(12.0),
            ui.visuals().weak_text_color(),
        );
        let status_y = header.bottom() + 13.0;
        let ready = viewer.connected();
        let status = ui.painter().text(
            pos2(header.center().x + 6.0, status_y),
            Align2::CENTER_CENTER,
            if ready { "Connected" } else { "Desktop stream" },
            egui::FontId::proportional(12.0),
            ui.visuals().weak_text_color(),
        );
        if ready {
            ui.painter().circle_filled(
                status.left_center() - vec2(9.0, 0.0),
                3.0,
                Color32::from_rgb(121, 205, 152),
            );
        }
        viewer.show(
            ui,
            Rect::from_min_max(pos2(safe.left(), header.bottom() + 26.0), safe.max),
        );
    }

    fn home_page(&mut self, ui: &mut Ui, safe: Rect, drawer_visible: bool) {
        let header = Rect::from_min_size(safe.min, vec2(safe.width(), 49.0));
        ui.painter()
            .rect_filled(header, 0, Color32::from_rgb(22, 22, 27));
        ui.painter().text(
            header.center(),
            Align2::CENTER_CENTER,
            "Home",
            egui::FontId::proportional(17.0),
            SIDEBAR_TEXT,
        );
        let menu = Rect::from_center_size(
            pos2(header.left() + 32.0, header.center().y),
            vec2(38.0, 38.0),
        );
        if !drawer_visible
            && navigation_button_with_radius(
                ui,
                menu,
                NavigationIcon::Menu,
                "Open sidebar",
                false,
                0.0,
            )
        {
            self.sidebar_open = true;
        }

        let hosts = self.servers.connected_hosts();
        let towers = self.projects.home_towers(&hosts);
        let empty = match self.tailnet.state() {
            tailnet::State::Connecting | tailnet::State::Reconnecting => {
                "Reconnecting to Tailscale…"
            }
            _ if self.servers.project_connections_pending() => "Waiting for SSH connections…",
            _ => "Connect a server in Server to see its tower.",
        };
        let canvas = Rect::from_min_max(header.left_bottom(), safe.max);
        if let Some((host, label, project)) = self.home.show(ui, canvas, towers, empty)
            && self.projects.open_from_home(&host, label, &project)
        {
            self.page = Page::Projects;
        }
    }

    fn secondary_page(&mut self, ui: &mut Ui, screen: Rect, safe: Rect, drawer_visible: bool) {
        if matches!(self.page, Page::Desktops | Page::Projects) && self.desktops.viewer.is_some() {
            self.desktop_viewer(ui, safe);
            return;
        }
        if self.page == Page::Projects {
            self.projects.show(
                ui,
                safe,
                drawer_visible,
                &mut self.sidebar_open,
                &mut self.desktops,
                &self.servers,
                *self.tailnet.state(),
            );
            return;
        }
        let title = match self.page {
            Page::Server => self.servers.title(),
            Page::Desktops => "Desktops",
            #[cfg(target_os = "linux")]
            Page::Notifications => "Notifications",
            _ => "Settings",
        };
        #[cfg(target_os = "linux")]
        if self.page == Page::Settings {
            self.linux_settings_page(ui, safe);
            return;
        }
        let header = Rect::from_min_max(
            pos2(screen.left(), safe.top()),
            pos2(screen.right(), safe.top() + 54.0),
        );
        ui.painter()
            .rect_filled(header, 0.0, Color32::from_rgb(22, 22, 27));
        ui.painter().hline(
            header.x_range(),
            header.bottom(),
            Stroke::new(1.0, Color32::from_gray(43)),
        );
        ui.painter().text(
            header.center(),
            Align2::CENTER_CENTER,
            title,
            egui::FontId::proportional(18.0),
            ui.visuals().strong_text_color(),
        );
        let server_page = self.page == Page::Server;
        let desktops_page = self.page == Page::Desktops;
        let nested = server_page && self.servers.is_nested();
        let leading = Rect::from_center_size(
            pos2(header.left() + 34.0, header.center().y),
            vec2(44.0, 44.0),
        );
        let menu = if nested {
            Rect::from_center_size(
                pos2(header.right() - 34.0, header.center().y),
                leading.size(),
            )
        } else {
            leading
        };
        let desktop_modal = desktops_page && self.desktops.has_modal();
        let open_menu = if server_page || desktops_page {
            !drawer_visible
                && !desktop_modal
                && navigation_button_with_radius(
                    ui,
                    menu,
                    NavigationIcon::Menu,
                    "Open sidebar",
                    false,
                    0.0,
                )
        } else {
            sidebar_trigger(ui, menu, drawer_visible)
        };
        if open_menu {
            self.sidebar_open = true;
            return;
        }
        let back_key = !drawer_visible
            && !desktop_modal
            && ui.input_mut(|input| {
                input.consume_key(Modifiers::NONE, Key::Escape)
                    || input.consume_key(Modifiers::NONE, Key::BrowserBack)
            });
        if nested {
            if navigation_button_with_radius(ui, leading, NavigationIcon::Back, "Back", false, 0.0)
                || back_key
            {
                self.servers.back();
                return;
            }
        } else if back_key {
            let search = if desktops_page {
                desktops::search_id()
            } else {
                servers::server_search_id()
            };
            if (server_page || desktops_page) && ui.memory(|memory| memory.has_focus(search)) {
                ui.memory_mut(|memory| memory.surrender_focus(search));
            } else {
                self.sidebar_open = true;
                return;
            }
        }

        let body = Rect::from_min_max(
            pos2(safe.left() + 16.0, header.bottom() + 16.0),
            pos2(safe.right() - 16.0, safe.bottom() - 16.0),
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(body)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                if server_page && !nested {
                    if self.servers.show(
                        ui,
                        self.tailnet.state(),
                        #[cfg(target_os = "android")]
                        &self.activity,
                    ) {
                        self.page = Page::Settings;
                    }
                    return;
                }
                if desktops_page {
                    if self.desktops.show(ui, safe, self.servers.connected_hosts()) {
                        self.page = Page::Server;
                    }
                    return;
                }
                #[cfg(target_os = "linux")]
                if self.page == Page::Notifications {
                    ui.set_clip_rect(ui.clip_rect().intersect(body));
                    if let Some(entry) = self.notifications.show(ui, body.height()) {
                        self.desktops.viewer = None;
                        self.projects.open_notification(entry);
                        self.page = Page::Projects;
                    }
                    return;
                }
                egui::ScrollArea::vertical()
                    .id_salt(title)
                    .auto_shrink([false, true])
                    .show(ui, |ui| {
                        if self.page == Page::Server {
                            if self.servers.show(
                                ui,
                                self.tailnet.state(),
                                #[cfg(target_os = "android")]
                                &self.activity,
                            ) {
                                self.page = Page::Settings;
                            }
                            return;
                        }
                        self.tailnet.show(ui);
                        #[cfg(target_os = "android")]
                        {
                            ui.add_space(12.0);
                            self.background_connection_settings(ui);
                        }
                        ui.add_space(12.0);
                        self.ssh_key.show(ui, &self.activity);
                    });
            },
        );
    }

    #[cfg(target_os = "linux")]
    fn linux_settings_page(&mut self, ui: &mut Ui, bounds: Rect) {
        use linux::settings::{BACKGROUND, BORDER};

        ui.painter().rect_filled(bounds, 0.0, BACKGROUND);
        let header = Rect::from_min_size(bounds.min, vec2(bounds.width(), 54.0));
        ui.painter()
            .hline(header.x_range(), header.bottom(), Stroke::new(1.0, BORDER));
        ui.painter().text(
            header.center(),
            Align2::CENTER_CENTER,
            "Settings",
            egui::FontId::proportional(18.0),
            SIDEBAR_TEXT,
        );

        let menu = Rect::from_center_size(header.left_center() + vec2(30.0, 0.0), vec2(40.0, 40.0));
        let toggle = ui.interact(menu, ui.scope_id().with("settings-sidebar"), Sense::click());
        let label = if self.sidebar_open {
            "Close sidebar"
        } else {
            "Open sidebar"
        };
        toggle.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
        if toggle.hovered() || toggle.has_focus() {
            ui.painter().rect_filled(menu, 0.0, linux::settings::CARD);
        }
        paint_navigation_icon(
            ui.painter(),
            menu.center(),
            NavigationIcon::Menu,
            SIDEBAR_TEXT,
        );
        if toggle.clicked() {
            self.sidebar_open = !self.sidebar_open;
        }

        let inset = if bounds.width() < 550.0 { 14.0 } else { 22.0 };
        let body = Rect::from_min_max(
            pos2(bounds.left() + inset, header.bottom() + inset),
            bounds.max - vec2(inset, inset),
        );
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(body)
                .layout(Layout::top_down(Align::Min)),
            |ui| {
                ui.set_clip_rect(ui.clip_rect().intersect(body));
                linux::settings::square_corners(ui);
                egui::ScrollArea::vertical()
                    .id_salt("linux-settings")
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        self.tailnet.show(ui);
                        ui.add_space(12.0);
                        self.linux_settings.appearance(ui);
                        ui.add_space(12.0);
                        self.ssh_key.show(ui, &self.activity);
                        ui.add_space(12.0);
                        self.notifications.settings(ui);
                        ui.add_space(12.0);
                        linux::settings::about(ui);
                    });
            },
        );
    }

    #[cfg(target_os = "android")]
    fn background_connection_settings(&self, ui: &mut Ui) {
        let vm = unsafe { jni::JavaVM::from_raw(self.activity.vm_as_ptr().cast()) };
        let raw = self.activity.activity_as_ptr() as jni::sys::jobject;
        let _ = vm.attach_current_thread(|env| {
            let activity = unsafe { env.as_cast_raw::<JObject>(&raw)? };
            let mut enabled = env
                .call_method(
                    &activity,
                    jni_str!("backgroundConnectionEnabled"),
                    jni_sig!("()Z"),
                    &[],
                )?
                .z()?;
            let alerts_allowed = env
                .call_method(
                    &activity,
                    jni_str!("completionAlertsAllowed"),
                    jni_sig!("()Z"),
                    &[],
                )?
                .z()?;
            let release_alerts_allowed = env
                .call_method(&activity, jni_str!("releaseAlertsAllowed"), jni_sig!("()Z"), &[])?
                .z()?;
            Frame::NONE
                .stroke(Stroke::new(1.0, Color32::from_gray(55)))
                .fill(Color32::from_rgb(22, 22, 27))
                .inner_margin(12)
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let gap = ui.spacing().item_spacing.x;
                    let control_width = 74.0;
                    let label_width =
                        (ui.available_width() - control_width - 20.0 - 2.0 * gap).max(1.0);
                    ui.horizontal(|ui| {
                        background_setting_icon(ui, false);
                        background_setting_label(
                            ui,
                            label_width,
                            "Background connection",
                            "Keep Orb connected when you leave.",
                        );
                        ui.spacing_mut().item_spacing.x = 0.0;
                        let previous = enabled;
                        for (option, label) in [(false, "Off"), (true, "On")] {
                            let selected = enabled == option;
                            let mut button =
                                Button::new(egui::RichText::new(label).color(if selected {
                                    SIDEBAR_ACCENT
                                } else {
                                    SIDEBAR_TEXT
                                }))
                                .corner_radius(0);
                            if selected {
                                button = button
                                    .fill(Color32::from_rgb(68, 48, 37))
                                    .stroke(Stroke::new(1.0, Color32::from_rgb(120, 86, 64)));
                            }
                            let response = ui.add_sized([control_width * 0.5, 44.0], button);
                            response.widget_info(|| {
                                egui::WidgetInfo::selected(
                                    egui::Role::Button,
                                    response.enabled(),
                                    selected,
                                    label,
                                )
                            });
                            if response.clicked() {
                                enabled = option;
                            }
                        }
                        if enabled != previous {
                            let _ = env.call_method(
                                &activity,
                                jni_str!("setBackgroundConnection"),
                                jni_sig!("(Z)V"),
                                &[enabled.into()],
                            );
                        }
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        background_setting_icon(ui, true);
                        background_setting_label(
                            ui,
                            label_width,
                            "Completion alerts",
                            "Sound when a Codex turn finishes in the background.",
                        );
                        let label = if alerts_allowed { "Manage" } else { "Allow" };
                        let button = Button::new(egui::RichText::new(label).color(SIDEBAR_ACCENT))
                            .corner_radius(0)
                            .fill(Color32::from_rgb(26, 25, 28))
                            .stroke(Stroke::new(1.0, Color32::from_rgb(120, 86, 64)));
                        if ui
                            .add_sized([control_width, 44.0], button)
                            .on_hover_text("Android notification settings")
                            .clicked()
                        {
                            let _ = env.call_method(
                                &activity,
                                jni_str!("manageCompletionAlerts"),
                                jni_sig!("()V"),
                                &[],
                            );
                        }
                    });
                    ui.separator();
                    ui.horizontal(|ui| {
                        background_setting_icon(ui, true);
                        background_setting_label(
                            ui,
                            label_width,
                            "Release alerts",
                            "Notify when a new Orb version is available.",
                        );
                        let label = if release_alerts_allowed { "Manage" } else { "Allow" };
                        let button = Button::new(egui::RichText::new(label).color(SIDEBAR_ACCENT))
                            .corner_radius(0)
                            .fill(Color32::from_rgb(26, 25, 28))
                            .stroke(Stroke::new(1.0, Color32::from_rgb(120, 86, 64)));
                        if ui.add_sized([control_width, 44.0], button).clicked() {
                            let _ = env.call_method(
                                &activity,
                                jni_str!("manageReleaseAlerts"),
                                jni_sig!("()V"),
                                &[],
                            );
                        }
                    });
                });
            Ok::<_, jni::errors::Error>(())
        });
    }

    fn sidebar(&mut self, ui: &mut Ui, screen: Rect, safe: Rect, progress: f32) {
        let width = sidebar_width(screen);
        let left = screen.left() - width * (1.0 - progress);
        let drawer = Rect::from_min_max(pos2(left, safe.top()), pos2(left + width, safe.bottom()));
        #[cfg(target_os = "android")]
        ui.painter().rect_filled(
            safe,
            0.0,
            Color32::from_black_alpha((112.0 * progress) as u8),
        );
        ui.painter()
            .rect_filled(drawer, 0.0, Color32::from_rgb(22, 22, 27));

        ui.painter().vline(
            drawer.right(),
            drawer.y_range(),
            Stroke::new(1.0, Color32::from_rgb(49, 47, 55)),
        );

        let search_id = ui.scope_id().with("sidebar-search");
        let back = ui.input_mut(|input| {
            input.consume_key(Modifiers::NONE, Key::Escape)
                || input.consume_key(Modifiers::NONE, Key::BrowserBack)
        });
        if back || self.sidebar_scrim_clicked(ui, drawer, safe) {
            self.sidebar_open = false;
            ui.memory_mut(|memory| memory.surrender_focus(search_id));
        }

        let row = Rect::from_min_size(
            pos2(drawer.left() + 14.0, safe.top() + 12.0),
            vec2(width - 28.0, 44.0),
        );
        let show_close = !(cfg!(target_os = "linux") && self.page == Page::Settings);
        let collapse = Rect::from_min_size(row.right_top() - vec2(44.0, 0.0), vec2(44.0, 44.0));
        let search = if show_close {
            Rect::from_min_max(row.min, collapse.left_bottom())
        } else {
            row
        };
        let focused = ui.memory(|memory| memory.has_focus(search_id));
        let outline = Color32::from_rgb(65, 63, 70);
        ui.painter().rect(
            row,
            0,
            Color32::from_rgb(20, 20, 24),
            Stroke::new(1.0, if focused { SIDEBAR_ACCENT } else { outline }),
            StrokeKind::Inside,
        );
        if show_close {
            let close = ui.interact(
                collapse,
                ui.scope_id().with("sidebar-close"),
                Sense::click(),
            );
            close.widget_info(|| {
                egui::WidgetInfo::labeled(egui::Role::Button, true, "Close sidebar")
            });
            if close.hovered() || close.has_focus() || close.is_pointer_button_down_on() {
                ui.painter()
                    .rect_filled(collapse.shrink(1.0), 0, Color32::from_rgb(47, 38, 35));
            }
            ui.painter()
                .vline(collapse.left(), row.y_range(), Stroke::new(1.0, outline));
            paint_navigation_icon(
                ui.painter(),
                collapse.center(),
                NavigationIcon::Back,
                SIDEBAR_ACCENT,
            );
            if close.clicked() {
                ui.memory_mut(|memory| memory.surrender_focus(search_id));
                self.sidebar_open = false;
            }
        }

        let lens = search.left_center() + vec2(17.0, -1.5);
        let lens_stroke = Stroke::new(1.7, SIDEBAR_ACCENT);
        ui.painter().circle_stroke(lens, 5.0, lens_stroke);
        ui.painter()
            .line_segment([lens + vec2(3.5, 3.5), lens + vec2(7.0, 7.0)], lens_stroke);
        ui.scope(|ui| {
            ui.visuals_mut().weak_text_color = Some(SIDEBAR_MUTED);
            let text =
                Rect::from_min_max(search.min + vec2(34.0, 0.0), search.max - vec2(8.0, 0.0));
            ui.put(
                text,
                TextEdit::singleline(&mut self.search)
                    .id(search_id)
                    .hint_text("Search…")
                    .desired_width(text.width())
                    .frame(Frame::NONE)
                    .align(Align2::LEFT_CENTER),
            );
        });

        let home_row =
            Rect::from_min_size(row.left_bottom() + vec2(0.0, 10.0), vec2(row.width(), 44.0));
        let projects_row = Rect::from_min_size(home_row.left_bottom(), home_row.size());
        let server_row = Rect::from_min_size(projects_row.left_bottom(), home_row.size());
        let desktop_row = Rect::from_min_size(server_row.left_bottom(), home_row.size());
        #[cfg(target_os = "linux")]
        let notifications_row = Rect::from_min_size(desktop_row.left_bottom(), home_row.size());
        #[cfg(target_os = "linux")]
        let settings_row = Rect::from_min_size(notifications_row.left_bottom(), home_row.size());
        for (item, label, page) in [
            (home_row, "Home", Page::Home),
            (projects_row, "Projects", Page::Projects),
            (server_row, "Server", Page::Server),
            (desktop_row, "Desktops", Page::Desktops),
            #[cfg(target_os = "linux")]
            (notifications_row, "Notifications", Page::Notifications),
            #[cfg(target_os = "linux")]
            (settings_row, "Settings", Page::Settings),
        ] {
            if ui
                .scope_builder(UiBuilder::new().max_rect(item), |ui| {
                    #[cfg(target_os = "linux")]
                    let unread = if page == Page::Notifications {
                        self.notifications.unread()
                    } else {
                        0
                    };
                    #[cfg(target_os = "android")]
                    let unread = 0;
                    sidebar_item(ui, label, self.page == page, unread)
                })
                .inner
            {
                ui.memory_mut(|memory| memory.surrender_focus(search_id));
                if cfg!(target_os = "android") {
                    self.sidebar_open = false;
                }
                self.page = page;
            }
        }
        #[cfg(target_os = "android")]
        let footer_top = desktop_row.bottom() + 8.0;
        #[cfg(target_os = "linux")]
        let footer_top = settings_row.bottom() + 8.0;
        let footer = Rect::from_min_max(
            pos2(row.left(), footer_top),
            pos2(row.right(), safe.bottom() - 16.0),
        );
        if footer.height() < 92.0 {
            return;
        }
        ui.scope_builder(
            UiBuilder::new()
                .max_rect(footer)
                .layout(Layout::bottom_up(Align::Min)),
            |ui| self.sidebar_footer(ui, search_id),
        );
    }

    fn sidebar_scrim_clicked(&self, ui: &mut Ui, drawer: Rect, safe: Rect) -> bool {
        if cfg!(target_os = "linux") {
            return false;
        }
        let outside = Rect::from_min_max(pos2(drawer.right(), safe.top()), safe.right_bottom());
        ui.interact(outside, ui.scope_id().with("sidebar-scrim"), Sense::click())
            .clicked()
    }

    #[cfg(target_os = "linux")]
    fn sidebar_footer(&mut self, ui: &mut Ui, _: Id) {
        ui.label(egui::RichText::new(format!("v{VERSION}")).color(SIDEBAR_MUTED));
    }

    #[cfg(target_os = "android")]
    fn sidebar_footer(&mut self, ui: &mut Ui, search_id: Id) {
        let (label, enabled) = match &self.update {
            Update::Checking(_) => ("Checking…", false),
            Update::Installing(_) => ("Updating…", false),
            _ => ("Update", true),
        };
        let (button_rect, _) =
            ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::hover());
        let button_ui = UiBuilder::new()
            .max_rect(button_rect)
            .layout(Layout::centered_and_justified(egui::Direction::TopDown));
        let button_ui = if enabled {
            button_ui
        } else {
            button_ui.disabled()
        };
        let clicked = ui
            .scope_builder(button_ui, |ui| {
                ui.add(Button::new(egui::RichText::new(label).color(SIDEBAR_TEXT)).corner_radius(0))
            })
            .inner
            .clicked();
        if clicked {
            let (send, reply) = mpsc::channel();
            let context = ui.ctx().clone();
            self.update = Update::Checking(reply);
            std::thread::spawn(move || {
                let _ = send.send(check_update());
                context.request_repaint();
            });
        }
        match &self.update {
            Update::Current => {
                ui.weak("You’re up to date");
            }
            Update::Installing(message) => {
                ui.weak(message);
            }
            Update::Failed(message) => {
                ui.label(message);
            }
            _ => {}
        }
        ui.horizontal(|ui| {
            ui.add_space(10.0);
            ui.colored_label(SIDEBAR_MUTED, format!("v{VERSION}"));
        });
        ui.add_space(4.0);
        ui.separator();
        if ui.available_height() >= 44.0 {
            if sidebar_item(ui, "Settings", self.page == Page::Settings, 0) {
                ui.memory_mut(|memory| memory.surrender_focus(search_id));
                self.sidebar_open = false;
                self.page = Page::Settings;
            }
        }
    }
}

#[cfg(target_os = "android")]
fn background_setting_label(ui: &mut Ui, width: f32, title: &str, detail: &str) {
    ui.vertical(|ui| {
        ui.set_width(width);
        ui.spacing_mut().item_spacing.y = 3.0;
        ui.add(egui::Label::new(egui::RichText::new(title).size(13.0).strong()).wrap());
        ui.add(
            egui::Label::new(egui::RichText::new(detail).size(11.5).color(SIDEBAR_MUTED)).wrap(),
        );
    });
}

#[cfg(target_os = "android")]
fn background_setting_icon(ui: &mut Ui, bell: bool) {
    let (rect, _) = ui.allocate_exact_size(vec2(20.0, 20.0), Sense::hover());
    let center = rect.center();
    let stroke = Stroke::new(1.5, SIDEBAR_MUTED);
    if bell {
        ui.painter().add(egui::Shape::closed_line(
            [
                (-7.0, 5.0),
                (-5.0, 2.0),
                (-5.0, -2.0),
                (-3.0, -6.0),
                (0.0, -7.0),
                (3.0, -6.0),
                (5.0, -2.0),
                (5.0, 2.0),
                (7.0, 5.0),
            ]
            .map(|(x, y)| center + vec2(x, y))
            .to_vec(),
            stroke,
        ));
        ui.painter()
            .line_segment([center + vec2(-1.5, 7.0), center + vec2(1.5, 7.0)], stroke);
    } else {
        for direction in [-1.0, 1.0] {
            ui.painter().add(egui::Shape::line(
                [
                    (1.0, -2.0),
                    (4.0, -6.0),
                    (7.0, -6.0),
                    (8.0, -4.0),
                    (7.0, -2.0),
                    (3.0, 2.0),
                ]
                .map(|(x, y)| center + vec2(x * direction, y * direction))
                .to_vec(),
                stroke,
            ));
        }
        ui.painter()
            .line_segment([center + vec2(-2.5, 2.5), center + vec2(2.5, -2.5)], stroke);
    }
}

fn sidebar_width(screen: Rect) -> f32 {
    if cfg!(target_os = "linux") {
        (screen.width() * 0.26).clamp(205.0, 250.0)
    } else {
        (screen.width() * 0.77).min(360.0)
    }
}

fn sidebar_item(ui: &mut Ui, label: &str, selected: bool, unread: usize) -> bool {
    let (row, response) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click());
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            egui::Role::Button,
            true,
            if unread == 0 {
                label.to_owned()
            } else {
                format!("{label}, {unread} unread")
            },
        )
    });
    let pressed = response.is_pointer_button_down_on();
    let active = selected || response.hovered() || response.has_focus() || pressed;
    if active {
        let fill = if pressed {
            Color32::from_rgb(60, 45, 40)
        } else if selected {
            Color32::from_rgb(48, 40, 37)
        } else {
            Color32::from_rgb(35, 34, 40)
        };
        ui.painter().rect_filled(row, 0, fill);
    }
    if selected {
        let indicator = Rect::from_min_size(row.min, vec2(2.0, row.height()));
        ui.painter().rect_filled(indicator, 0, SIDEBAR_ACCENT);
    }
    let tint = if selected {
        SIDEBAR_ACCENT
    } else {
        SIDEBAR_TEXT
    };
    let center = row.left_center() + vec2(20.0, 0.0);
    let stroke = Stroke::new(1.5, tint);
    if label == "Server" {
        for y in [-5.0, 5.0] {
            let tray = Rect::from_center_size(center + vec2(0.0, y), vec2(19.0, 8.0));
            ui.painter()
                .rect_stroke(tray, 0, stroke, StrokeKind::Inside);
            ui.painter()
                .circle_filled(tray.right_center() - vec2(4.0, 0.0), 1.1, tint);
        }
    } else if label == "Desktops" {
        desktops::paint_monitor(ui, center, tint);
    } else if label == "Projects" {
        ui.painter().add(egui::Shape::closed_line(
            vec![
                center + vec2(-9.0, -6.0),
                center + vec2(-3.0, -6.0),
                center + vec2(0.0, -3.0),
                center + vec2(9.0, -3.0),
                center + vec2(9.0, 6.0),
                center + vec2(-9.0, 6.0),
            ],
            stroke,
        ));
    } else if label == "Home" {
        ui.painter().add(egui::Shape::closed_line(
            vec![
                center + vec2(-8.0, -1.0),
                center + vec2(0.0, -8.0),
                center + vec2(8.0, -1.0),
                center + vec2(8.0, 8.0),
                center + vec2(-8.0, 8.0),
            ],
            stroke,
        ));
    } else if cfg!(target_os = "linux") && label == "Notifications" {
        #[cfg(target_os = "linux")]
        linux::notifications::paint_bell(ui, center, tint);
    } else {
        let mut outline = Vec::with_capacity(32);
        for tooth in 0..8 {
            for (offset, radius) in [(-0.30, 7.0), (-0.18, 9.0), (0.18, 9.0), (0.30, 7.0)] {
                let angle = tooth as f32 * std::f32::consts::FRAC_PI_4 + offset;
                outline.push(center + vec2(angle.cos(), angle.sin()) * radius);
            }
        }
        ui.painter().add(egui::Shape::closed_line(outline, stroke));
        ui.painter().circle_stroke(center, 3.0, stroke);
    }
    ui.painter().text(
        row.left_center() + vec2(40.0, 0.0),
        Align2::LEFT_CENTER,
        label,
        egui::FontId::proportional(15.0),
        tint,
    );
    if unread > 0 {
        ui.painter().text(
            row.right_center() - vec2(12.0, 0.0),
            Align2::RIGHT_CENTER,
            if unread > 99 {
                "99+".into()
            } else {
                unread.to_string()
            },
            egui::FontId::proportional(14.0),
            SIDEBAR_ACCENT,
        );
    }
    response.clicked()
}

impl eframe::App for Orb {
    fn ui(&mut self, ui: &mut egui::Ui, _: &mut eframe::Frame) {
        #[cfg(target_os = "android")]
        {
            if let Update::Checking(reply) = &self.update {
                match reply.try_recv() {
                    Ok(result) => self.update = result,
                    Err(mpsc::TryRecvError::Empty) => {}
                    Err(mpsc::TryRecvError::Disconnected) => {
                        self.update = Update::Failed("Update check interrupted. Try again.".into());
                    }
                }
            }

            if let Update::Available { url, sha256, size, .. } = &self.update {
                self.update = if self.start_update(url, sha256, *size).is_ok() {
                    Update::Installing("Preparing update…".into())
                } else {
                    Update::Failed("Couldn’t start the Android updater.".into())
                };
            }
            if matches!(self.update, Update::Installing(_)) {
                self.update = match self.installer_status() {
                    Ok(status) if status == "done" => Update::Current,
                    Ok(status) if status.starts_with("busy:") => {
                        ui.ctx().request_repaint_after(Duration::from_millis(250));
                        Update::Installing(status[5..].into())
                    }
                    Ok(status) if status.starts_with("error:") => {
                        Update::Failed(status[6..].into())
                    }
                    _ => Update::Failed("Update interrupted. Try again.".into()),
                };
            }
        }
        self.tailnet.poll(
            ui.ctx(),
            &self.activity,
            cfg!(target_os = "linux") || self.page != Page::Home || self.servers.has_connections(),
        );
        self.servers.tick(ui.ctx(), self.tailnet.connected());
        #[cfg(target_os = "linux")]
        self.notifications
            .poll(ui.ctx(), &self.servers.connected_hosts());
        #[cfg(target_os = "android")]
        self.projects.begin_composer_frame(&self.activity);
        #[cfg(target_os = "linux")]
        {
            self.projects.begin_linux_frame(ui.ctx());
            if ui.input_mut(|input| input.consume_key(Modifiers::NONE, Key::F11)) {
                let fullscreen = ui.input(|input| input.viewport().fullscreen.unwrap_or(false));
                ui.ctx()
                    .send_viewport_cmd(egui::ViewportCommand::Fullscreen(!fullscreen));
            }
            if ui.input_mut(|input| input.consume_key(Modifiers::CTRL, Key::B)) {
                self.sidebar_open = !self.sidebar_open;
            }
        }
        self.projects
            .poll(ui.ctx(), &self.servers, *self.tailnet.state());

        egui::CentralPanel::default()
            .frame(Frame::central_panel(ui.style()).inner_margin(0))
            .show(ui, |ui| {
                let screen = ui.max_rect();
                #[cfg(target_os = "android")]
                let safe = {
                    let content = self.activity.content_rect();
                    let scale = ui.ctx().pixels_per_point();
                    let (bar_top, bar_bottom) = self.system_bar_insets().unwrap_or_default();
                    let top = (bar_top.max(content.top as f32) / scale).max(24.0);
                    let content_bottom = if content.bottom > content.top {
                        screen.height() - content.bottom as f32 / scale
                    } else {
                        0.0
                    };
                    let keyboard_bottom = self
                        .visible_window_bottom()
                        .ok()
                        .filter(|bottom| *bottom > 0.0)
                        .map_or(0.0, |visible| screen.height() - visible / scale);
                    let bottom = content_bottom
                        .max(keyboard_bottom)
                        .max(bar_bottom / scale)
                        .max(24.0);
                    Rect::from_min_max(
                        pos2(screen.left(), screen.top() + top),
                        pos2(screen.right(), screen.bottom() - bottom),
                    )
                };
                #[cfg(target_os = "linux")]
                let safe = screen;
                let progress = ui.ctx().animate_bool_with_time(
                    Id::unique("orb-sidebar"),
                    self.sidebar_open,
                    0.18,
                );
                let drawer_visible = self.sidebar_open || progress > 0.0;
                #[cfg(target_os = "android")]
                let body_bounds = safe;
                #[cfg(target_os = "linux")]
                let body_bounds = {
                    linux::window_tabs::resize_edges(ui, screen);
                    let content_left = safe.left() + sidebar_width(screen) * progress;
                    let bar = Rect::from_min_max(
                        pos2(content_left, safe.top()),
                        pos2(safe.right(), safe.top() + linux::window_tabs::HEIGHT),
                    );
                    let actions = linux::window_tabs::show(
                        ui,
                        bar,
                        self.projects.tabs(),
                        self.page == Page::Projects,
                        self.page == Page::Home,
                    );
                    if actions.home {
                        self.desktops.viewer = None;
                        self.page = Page::Home;
                    }
                    if let Some(index) = actions.close {
                        self.projects.close_tab(index);
                    }
                    if let Some(index) = actions.focus {
                        self.desktops.viewer = None;
                        self.projects.focus_tab(index);
                        self.page = Page::Projects;
                    }
                    if actions.browse {
                        self.desktops.viewer = None;
                        self.projects.show_catalog();
                        self.page = Page::Projects;
                    }
                    if let Some((from, insertion)) = actions.reorder {
                        self.projects.reorder_tab(from, insertion);
                    }
                    Rect::from_min_max(pos2(content_left, bar.bottom()), safe.max)
                };
                let body = if drawer_visible && cfg!(target_os = "android") {
                    UiBuilder::new().disabled()
                } else {
                    UiBuilder::new()
                };
                ui.scope_builder(body, |ui| {
                    if self.page != Page::Home {
                        self.secondary_page(ui, body_bounds, body_bounds, drawer_visible);
                    } else {
                        self.home_page(ui, body_bounds, drawer_visible);
                    }
                });
                if drawer_visible {
                    self.sidebar(ui, screen, safe, progress);
                }
            });
        #[cfg(target_os = "android")]
        self.projects
            .finish_composer_frame(ui.ctx(), &self.activity);
        self.remember_page();
    }

    #[cfg(target_os = "android")]
    fn output_hook(&mut self, _: &egui::Context, output: &mut egui::FullOutput) {
        // Winit keeps a separate clipboard on Android. Mirror egui's text copy commands
        // to the system clipboard while keeping the original commands for in-app paste.
        if let Some(text) = output
            .platform_output
            .commands
            .iter()
            .rev()
            .find_map(|command| match command {
                egui::OutputCommand::CopyText(text) => Some(text),
                _ => None,
            })
        {
            let _ = self.copy_to_android(text);
        }
        // Send web links to Android's resolver instead of the desktop browser handler.
        output.platform_output.commands.retain(|command| {
            if let egui::OutputCommand::OpenUrl(link) = command {
                if let Err(error) = self.open_android_link(&link.url) {
                    eprintln!("Orb could not hand a link to Android: {error}");
                }
                false
            } else {
                true
            }
        });
    }
}

fn sidebar_trigger(ui: &mut Ui, rect: Rect, drawer_visible: bool) -> bool {
    !drawer_visible && navigation_button(ui, rect, NavigationIcon::Menu, "Open sidebar", false)
}

enum NavigationIcon {
    Back,
    Down,
    Menu,
}

fn navigation_button(
    ui: &mut Ui,
    rect: Rect,
    glyph: NavigationIcon,
    label: &str,
    active: bool,
) -> bool {
    let radius = if matches!(glyph, NavigationIcon::Down) {
        rect.width() / 2.0
    } else {
        10.0
    };
    navigation_button_with_radius(ui, rect, glyph, label, active, radius)
}

fn navigation_button_with_radius(
    ui: &mut Ui,
    rect: Rect,
    glyph: NavigationIcon,
    label: &str,
    active: bool,
    radius: f32,
) -> bool {
    let response = ui.interact(rect, ui.scope_id().with(label), Sense::click());
    response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Button, true, label));
    let highlighted =
        response.hovered() || response.has_focus() || response.is_pointer_button_down_on();
    let (fill, border, icon) = if active {
        (
            if highlighted {
                Color32::from_rgb(65, 46, 40)
            } else {
                Color32::from_rgb(50, 38, 35)
            },
            Color32::from_rgb(116, 85, 70),
            SIDEBAR_ACCENT,
        )
    } else {
        (
            Color32::from_gray(if highlighted { 44 } else { 34 }),
            Color32::from_gray(58),
            Color32::from_gray(204),
        )
    };
    ui.painter().rect(
        rect,
        radius,
        fill,
        Stroke::new(1.0, border),
        StrokeKind::Inside,
    );
    paint_navigation_icon(ui.painter(), rect.center(), glyph, icon);
    response.clicked()
}

fn paint_navigation_icon(
    painter: &egui::Painter,
    center: egui::Pos2,
    glyph: NavigationIcon,
    icon: Color32,
) {
    let stroke = Stroke::new(1.8, icon);
    match glyph {
        NavigationIcon::Back => {
            let tip = center - vec2(3.0, 0.0);
            painter.line_segment([center + vec2(3.0, -6.0), tip], stroke);
            painter.line_segment([tip, center + vec2(3.0, 6.0)], stroke);
        }
        NavigationIcon::Down => {
            let tip = center + vec2(0.0, 6.0);
            painter.line_segment([center - vec2(0.0, 6.0), tip], stroke);
            painter.line_segment([center - vec2(5.0, 0.0), tip], stroke);
            painter.line_segment([center + vec2(5.0, 0.0), tip], stroke);
        }
        NavigationIcon::Menu => {
            for y in [-5.0, 0.0, 5.0] {
                painter.line_segment([center + vec2(-7.0, y), center + vec2(7.0, y)], stroke);
            }
        }
    }
}

#[cfg(target_os = "android")]
#[unsafe(no_mangle)]
fn android_main(activity: OrbPlatform) {
    let options = eframe::NativeOptions {
        android_app: Some(activity.clone()),
        ..Default::default()
    };
    let result = run(activity, options);
    composer_input::uninstall();
    result.expect("Orb startup failed");
}

fn run(activity: OrbPlatform, options: eframe::NativeOptions) -> eframe::Result {
    eframe::run_native(
        "Orb",
        options,
        Box::new(move |context| {
            context.egui_ctx.set_theme(egui::ThemePreference::Dark);
            #[cfg(target_os = "android")]
            {
                composer_input::install(&context.egui_ctx);
                install_android_fonts(&context.egui_ctx);
            }
            install_unicode_fallbacks(&context.egui_ctx);
            install_copy_icon(&context.egui_ctx);
            let root = activity.internal_data_path();
            #[cfg(target_os = "android")]
            let page_path = root.as_ref().map(|root| root.join("last-page.json"));
            #[cfg(target_os = "linux")]
            let page_path = Some(activity.config.join("last-page.json"));
            let last_page: SavedPage = page_path
                .as_ref()
                .and_then(|path| fs::read(path).ok())
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .unwrap_or_default();
            let mut servers = servers::Servers::new(root.clone());
            let page = match &last_page {
                SavedPage::Home => Page::Home,
                SavedPage::Projects => Page::Projects,
                SavedPage::Server(screen) => {
                    servers.restore_screen(screen);
                    Page::Server
                }
                SavedPage::Desktops => Page::Desktops,
                #[cfg(target_os = "linux")]
                SavedPage::Notifications => Page::Notifications,
                SavedPage::Settings => Page::Settings,
            };
            Ok(Box::new(Orb {
                tailnet: tailnet::Tailnet::new(&activity),
                ssh_key: ssh_key_card::SshKeyCard::new(root.as_deref()),
                servers,
                desktops: desktops::Desktops::default(),
                projects: projects::Projects::new(root.clone()),
                home: home::Home::new(root),
                #[cfg(target_os = "linux")]
                linux_settings: linux::settings::Settings::new(
                    activity.config.join("settings.json"),
                    &context.egui_ctx,
                ),
                #[cfg(target_os = "linux")]
                notifications: linux::notifications::Notifications::new(
                    activity.config.join("notifications.json"),
                ),
                activity,
                #[cfg(target_os = "android")]
                update: Update::Idle,
                sidebar_open: cfg!(target_os = "linux"),
                page,
                page_path,
                last_page,
                search: String::new(),
            }))
        }),
    )
}

#[cfg(test)]
#[test]
fn unicode_fallbacks_render_currencies_and_symbols_in_both_font_families() {
    let ctx = egui::Context::default();
    install_unicode_fallbacks(&ctx);
    let _ = ctx.run_ui(egui::RawInput::default(), |ui| {
        ui.fonts_mut(|fonts| {
            for font in [egui::FontId::proportional(14.0), egui::FontId::monospace(14.0)] {
                for character in "₱₫฿₹₽₺₩₪₴₦₿€¥£ñΩЖ⌀".chars() {
                    assert!(fonts.has_glyph(&font, character), "missing {character}");
                }
            }
        });
    });
}
