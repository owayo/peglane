use std::sync::{OnceLock, mpsc};

use anyhow::{Context as _, Result};
use resvg::{tiny_skia, usvg};
use tray_icon::{
    Icon, TrayIcon, TrayIconBuilder, TrayIconEvent,
    menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Ready,
    Pending,
    Error,
}

pub enum Action {
    Open,
    Inbox,
    Agents,
    New,
    Toggle,
    Quit,
}

pub fn next_action() -> Option<Action> {
    MenuEvent::receiver()
        .try_iter()
        .find_map(|event| match event.id.as_ref() {
            "open" => Some(Action::Open),
            "inbox" => Some(Action::Inbox),
            "agents" => Some(Action::Agents),
            "new" => Some(Action::New),
            "toggle" => Some(Action::Toggle),
            "quit" => Some(Action::Quit),
            _ => None,
        })
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Activity {
    error: bool,
    approvals: usize,
    incoming: usize,
    reports: usize,
    waiting: usize,
}

impl Activity {
    pub fn new(alerts: &crate::model::Notices) -> Self {
        let mut activity = Self::default();
        for (kind, _) in alerts {
            match *kind {
                "conflict" => activity.error = true,
                "pending" => activity.approvals += 1,
                "incoming" => activity.incoming += 1,
                "report" => activity.reports += 1,
                "waiting" => activity.waiting += 1,
                _ => {}
            }
        }
        activity
    }

    pub fn with_error(mut self, error: bool) -> Self {
        self.error |= error;
        self
    }

    fn status(self) -> Status {
        if self.error {
            Status::Error
        } else if self == Self::default() {
            Status::Ready
        } else {
            Status::Pending
        }
    }

    fn summary(self, ja: bool) -> String {
        let mut parts = Vec::new();
        if self.error {
            parts.push(
                if ja {
                    "重複・エラー"
                } else {
                    "Conflict or error"
                }
                .to_owned(),
            );
        }
        for (count, jp, en) in [
            (self.approvals, "承認待ち", "Awaiting approval"),
            (self.incoming, "受信", "Incoming"),
            (self.reports, "結果の確認", "Results"),
            (
                self.waiting,
                "他の PC で入力待ち",
                "Waiting for input on other PCs",
            ),
        ] {
            if count > 0 {
                parts.push(if ja {
                    format!("{jp} {count}件")
                } else {
                    format!("{en} ({count})")
                });
            }
        }
        if parts.is_empty() {
            return if ja { "通常" } else { "Ready" }.to_owned();
        }
        parts.join(" · ")
    }
}

pub struct Tray {
    icon: TrayIcon,
    title: MenuItem,
    open: MenuItem,
    inbox: MenuItem,
    agents: MenuItem,
    new_request: MenuItem,
    toggle: MenuItem,
    quit: MenuItem,
    previous: Option<(Activity, bool, bool)>,
}

impl Tray {
    pub fn new() -> Result<Self> {
        // The native menu handles both buttons. Avoid queuing pointer events.
        TrayIconEvent::set_event_handler(Some(|_| {}));
        let title = MenuItem::new("Peglane", false, None);
        let open = MenuItem::with_id("open", "Open board", true, None);
        let inbox = MenuItem::with_id("inbox", "Open inbox", true, None);
        let agents = MenuItem::with_id("agents", "Show agents", true, None);
        let new_request = MenuItem::with_id("new", "New request", true, None);
        let toggle = MenuItem::with_id("toggle", "Pause sync", true, None);
        let quit = MenuItem::with_id("quit", "Quit", true, None);
        let menu = Menu::with_items(&[
            &title,
            &PredefinedMenuItem::separator(),
            &open,
            &inbox,
            &agents,
            &new_request,
            &toggle,
            &PredefinedMenuItem::separator(),
            &quit,
        ])?;
        let builder = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(true)
            .with_tooltip("Peglane");
        #[cfg(target_os = "macos")]
        let builder = builder
            .with_icon_templated(icon(Status::Ready)?)
            .with_autosave_name("Peglane");
        #[cfg(windows)]
        let builder = builder.with_icon(icon(Status::Ready)?);
        Ok(Self {
            icon: builder.build()?,
            title,
            open,
            inbox,
            agents,
            new_request,
            toggle,
            quit,
            previous: None,
        })
    }

    pub fn refresh(&mut self, activity: Activity, paused: bool, ja: bool) -> Result<()> {
        let current = (activity, paused, ja);
        if self.previous == Some(current) {
            return Ok(());
        }
        let label = |jp, en| if ja { jp } else { en };
        self.open.set_text(label("ボードを開く", "Open board"));
        self.inbox.set_text(if activity.approvals > 0 {
            label("受信箱で承認内容を確認", "Review approvals in inbox")
        } else {
            label("受信箱を開く", "Open inbox")
        });
        self.agents.set_text(if activity.waiting > 0 {
            label(
                "入力待ちのエージェントを確認",
                "Show agents waiting for input",
            )
        } else {
            label("エージェントを表示", "Show agents")
        });
        self.new_request
            .set_text(label("新しい依頼", "New request"));
        self.toggle.set_text(if paused {
            label("同期を再開", "Resume sync")
        } else {
            label("同期を一時停止", "Pause sync")
        });
        self.quit.set_text(label("終了", "Quit"));
        let status = activity.status();
        let state = activity.summary(ja);
        let mut title = format!("Peglane  ·  {state}");
        if paused {
            title.push_str(label("  ·  同期停止中", "  ·  Sync paused"));
        }
        self.title.set_text(&title);
        self.icon.set_tooltip(Some(&title))?;
        if self.previous.map_or(Status::Ready, |prev| prev.0.status()) != status {
            #[cfg(target_os = "macos")]
            self.icon.set_icon_templated(Some(icon(status)?))?;
            #[cfg(windows)]
            self.icon.set_icon(Some(icon(status)?))?;
        }
        self.previous = Some(current);
        Ok(())
    }
}

const SIZE: u32 = 36;

fn icon(status: Status) -> Result<Icon> {
    Ok(Icon::from_rgba(pixels(status, cfg!(windows))?, SIZE, SIZE)?)
}

fn pixels(status: Status, color: bool) -> Result<Vec<u8>> {
    // Maximize the three lanes at tray sizes. The open space under the short
    // lane is reserved for a shape that also works as a tinted macOS template.
    let badge = match status {
        Status::Ready => "",
        Status::Pending => r##"<circle cx="19.5" cy="18" r="3.75" fill="#f39a13"/>"##,
        Status::Error => {
            r##"<g fill="#f04438">
            <rect x="17.5" y="11" width="4" height="6.5" rx="1.8"/>
            <circle cx="19.5" cy="21" r="2"/>
        </g>"##
        }
    };
    let facets = if color {
        r##"<path fill="#fff" opacity=".28" d="M1.5 4a3 3 0 0 1 6 0l-3 3Z
            M9 4a3 3 0 0 1 6 0l-3 3Z M16.5 4a3 3 0 0 1 6 0l-3 3Z"/>"##
    } else {
        ""
    };
    let svg = format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" width="{SIZE}" height="{SIZE}" viewBox="0 0 24 24">
          <defs>
            <linearGradient id="blue" x2="0" y2="1">
              <stop stop-color="#359dff"/><stop offset="1" stop-color="#2463ed"/>
            </linearGradient>
            <linearGradient id="teal" x2="0" y2="1">
              <stop stop-color="#14c7bd"/><stop offset="1" stop-color="#009ba7"/>
            </linearGradient>
            <linearGradient id="green" x2="0" y2="1">
              <stop stop-color="#42dc9e"/><stop offset="1" stop-color="#10bd76"/>
            </linearGradient>
          </defs>
          <rect x="1.5" y="1" width="6" height="22" rx="3" fill="url(#blue)"/>
          <rect x="9" y="1" width="6" height="15" rx="3" fill="url(#teal)"/>
          <rect x="16.5" y="1" width="6" height="8" rx="3" fill="url(#green)"/>
          {facets}
          {badge}
        </svg>"##
    );
    let tree = usvg::Tree::from_str(&svg, &usvg::Options::default(), &usvg::Resolvers::default())?;
    let mut pixmap = tiny_skia::Pixmap::new(SIZE, SIZE).context("tray icon allocation failed")?;
    resvg::render(
        &tree,
        tiny_skia::Transform::identity(),
        &mut pixmap.as_mut(),
    );
    Ok(pixmap
        .pixels()
        .iter()
        .flat_map(|pixel| {
            let p = pixel.demultiply();
            if color {
                [p.red(), p.green(), p.blue(), p.alpha()]
            } else {
                [0, 0, 0, p.alpha()]
            }
        })
        .collect())
}

// A slow or unavailable notification service must never block the UI. The tray
// and inbox remain authoritative if the OS suppresses notifications.
pub fn notify(message: String) {
    static SENDER: OnceLock<mpsc::SyncSender<String>> = OnceLock::new();
    let sender = SENDER.get_or_init(|| {
        let (tx, rx) = mpsc::sync_channel::<String>(8);
        let _ = std::thread::Builder::new()
            .name("notifications".into())
            .spawn(move || {
                for text in rx {
                    show_notification(&text);
                }
            });
        tx
    });
    let _ = sender.try_send(message);
}

#[cfg(windows)]
fn show_notification(text: &str) {
    // Registered per-user by the Windows installer.
    let _ = tauri_winrt_notification::Toast::new("com.owayo.peglane")
        .title("Peglane")
        .text1(text)
        .show();
}

#[cfg(target_os = "macos")]
fn show_notification(text: &str) {
    // Keep the message outside the AppleScript source, including quotes and newlines.
    let _ = std::process::Command::new("/usr/bin/osascript")
        .args([
            "-e",
            "on run argv",
            "-e",
            r#"display notification (item 1 of argv) with title "Peglane""#,
            "-e",
            "end run",
            text,
        ])
        .output();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn transient_errors_leave_cached_notifications_intact() {
        let notices = crate::model::Notices::from([("incoming", "request".into())]);
        let cached = Activity::new(&notices);
        assert_eq!(cached.with_error(true).status(), Status::Error);
        assert_eq!(cached.with_error(false).status(), Status::Pending);
        assert_eq!(cached.with_error(false).summary(false), "Incoming (1)");
        let conflict = crate::model::Notices::from([("conflict", "card".into())]);
        assert_eq!(
            Activity::new(&conflict).with_error(false).status(),
            Status::Error
        );
        assert_eq!(Activity::default().with_error(true).status(), Status::Error);
    }

    #[test]
    fn waiting_and_incoming_alerts_never_imply_approval() {
        let alerts = crate::model::Notices::from([
            ("waiting", "agent".into()),
            ("incoming", "request".into()),
            ("report", "result".into()),
        ]);
        let activity = Activity::new(&alerts);
        assert_eq!(activity.status(), Status::Pending);
        assert!(!activity.summary(true).contains("承認"));
        assert!(!activity.summary(false).contains("approval"));
        assert!(activity.summary(true).contains("入力待ち 1件"));
        let mut combined = alerts;
        combined.insert(("pending", "one".into()));
        combined.insert(("pending", "two".into()));
        let activity = Activity::new(&combined).with_error(true);
        assert_eq!(activity.status(), Status::Error);
        assert!(activity.summary(true).contains("承認待ち 2件"));
        assert!(activity.summary(false).contains("Awaiting approval (2)"));
        assert_eq!(Activity::default().status(), Status::Ready);
    }

    #[test]
    fn tray_has_three_separate_lanes_and_no_background_tile() {
        let rgba = pixels(Status::Ready, true).unwrap();
        let rows = rgba.as_chunks::<4>().0;
        let sample = |x: usize, y: usize| rows[y * SIZE as usize + x];
        let [r, g, b, a] = sample(6, 18);
        assert!(a == 255 && b > g && g > r);
        let [r, g, b, a] = sample(18, 18);
        assert!(a == 255 && g > r && b > r);
        let [r, g, b, a] = sample(29, 8);
        assert!(a == 255 && g > b && b > r);
        for (x, y) in [(12, 7), (23, 7), (18, 29), (29, 18)] {
            assert_eq!(sample(x, y)[3], 0);
        }
    }

    #[test]
    fn badges_are_distinct_even_in_template_mode() {
        for color in [false, true] {
            let mut shapes = std::collections::HashSet::new();
            for status in [Status::Ready, Status::Pending, Status::Error] {
                let rgba = pixels(status, color).unwrap();
                assert_eq!(rgba.len(), (SIZE * SIZE * 4) as usize);
                let alpha: Vec<_> = rgba
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .map(|pixel| pixel[3])
                    .collect();
                assert!(alpha.contains(&0) && alpha.contains(&255));
                assert!(shapes.insert(alpha));
            }
        }
    }
}
