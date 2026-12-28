//! Windows owns this per-user setting. It is independent of the board and Save settings.
use super::*;
use std::path::PathBuf;
use windows::ApplicationModel::{Package, StartupTask, StartupTaskState as State};

mod installer;

const TASK_ID: &str = "PeglaneStartup";

#[derive(Clone)]
enum Installation {
    Store,
    Exe(PathBuf),
}

impl Installation {
    fn detect() -> Option<Self> {
        let exe = std::env::current_exe().ok()?;
        let root = exe.parent()?;
        // A portable copy can inherit a packaged terminal's identity.
        if let Ok(path) = Package::Current().and_then(|p| p.InstalledPath())
            && root == std::path::Path::new(&path.to_os_string())
        {
            return Some(Self::Store);
        }
        let installed = PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join(r"Programs\Peglane");
        let launcher = root.join("peglane-launcher.exe");
        (root == installed && launcher.is_file()).then_some(Self::Exe(launcher))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Enable,
    Disable,
    Read,
}

fn action(state: State, requested: Option<bool>) -> Action {
    match (state, requested) {
        (State::Disabled, Some(true)) => Action::Enable,
        (State::Enabled, Some(false)) => Action::Disable,
        _ => Action::Read,
    }
}

async fn store_task(requested: Option<bool>) -> windows::core::Result<State> {
    let task = StartupTask::GetAsync(&TASK_ID.into())?.await?;
    // A change in Windows Settings takes precedence over a stale switch.
    let state = task.State()?;
    match action(state, requested) {
        Action::Enable => task.RequestEnableAsync()?.await,
        Action::Disable => {
            task.Disable()?;
            task.State()
        }
        Action::Read => Ok(state),
    }
}

pub(super) struct Startup {
    installation: Installation,
    state: Option<State>,
    busy: bool,
}

impl Startup {
    pub(super) fn for_window(
        window: &mut Window,
        cx: &mut Context<Screen>,
    ) -> Option<Entity<Self>> {
        let installation = Installation::detect()?;
        Some(cx.new(|cx| {
            cx.observe_window_activation(window, |this: &mut Self, window, cx| {
                if window.is_window_active() {
                    this.refresh(None, cx);
                }
            })
            .detach();
            let mut startup = Self {
                installation,
                state: None,
                busy: false,
            };
            startup.refresh(None, cx);
            startup
        }))
    }

    fn refresh(&mut self, requested: Option<bool>, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        cx.notify();
        let installation = self.installation.clone();
        cx.spawn(async move |this, cx| {
            let state = match installation {
                Installation::Store => store_task(requested).await.ok(),
                Installation::Exe(path) => {
                    cx.background_spawn(async move { installer::update(&path, requested).ok() })
                        .await
                }
            };
            let _ = this.update(cx, |this, cx| {
                this.state = state;
                this.busy = false;
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for Startup {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let label = tr(
            "Windows サインイン時に Peglane を起動",
            "Start Peglane when I sign in to Windows",
        );
        let mut line = row().justify_between().child(label);
        let message = match self.state {
            Some(State::Enabled | State::Disabled)
                if matches!(self.installation, Installation::Exe(_)) =>
            {
                tr(
                    "デーモンをバックグラウンドで起動します。変更はすぐに保存されます。",
                    "Starts the daemon in the background. Changes are saved immediately.",
                )
            }
            Some(State::Enabled | State::Disabled) => tr(
                "トレイで起動します。変更はすぐに保存されます。",
                "Starts in the system tray. Changes are saved immediately.",
            ),
            Some(State::DisabledByUser) => tr(
                "Windows の「スタートアップ」で Peglane をオンにしてください。",
                "Turn on Peglane in Windows Startup settings.",
            ),
            Some(State::DisabledByPolicy | State::EnabledByPolicy) => tr(
                "この設定は管理者が管理しています。",
                "Your administrator manages this setting.",
            ),
            _ if self.busy => tr("確認中…", "Checking…"),
            _ if matches!(self.installation, Installation::Exe(_)) => tr(
                "自動起動を設定できません。タスク スケジューラの Peglane Daemon を確認してください。",
                "Startup is unavailable. Check Peglane Daemon in Task Scheduler.",
            ),
            _ => tr(
                "Windows のスタートアップ設定を確認してください。",
                "Check Windows Startup settings.",
            ),
        };
        if self.state.is_some() {
            line = line.child(
                Switch::new("windows-startup")
                    .accessibility_label(label)
                    .checked(matches!(
                        self.state,
                        Some(State::Enabled | State::EnabledByPolicy)
                    ))
                    .disabled(
                        self.busy || !matches!(self.state, Some(State::Enabled | State::Disabled)),
                    )
                    .on_change(
                        cx.listener(|this, checked, _, cx| this.refresh(Some(*checked), cx)),
                    ),
            );
        }
        let mut help = wrap().justify_between().child(hint(message));
        if !self.busy
            && matches!(self.installation, Installation::Store)
            && matches!(self.state, None | Some(State::DisabledByUser))
        {
            help = help.child(
                Button::new("open-startup")
                    .small()
                    .icon(IconName::ExternalLink)
                    .label(tr("スタートアップを開く", "Open Startup settings"))
                    .on_click(|_, _, cx| cx.open_url("ms-settings:startupapps")),
            );
        }
        col().gap_1().child(line).child(help)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_explicit_changes_to_editable_states_write_to_windows() {
        assert_eq!(action(State::Disabled, Some(true)), Action::Enable);
        assert_eq!(action(State::Enabled, Some(false)), Action::Disable);
        assert_eq!(action(State::Enabled, Some(true)), Action::Read);
        assert_eq!(action(State::Disabled, Some(false)), Action::Read);
        assert_eq!(action(State::Enabled, None), Action::Read);
        assert_eq!(action(State::Disabled, None), Action::Read);
        for state in [
            State::DisabledByUser,
            State::DisabledByPolicy,
            State::EnabledByPolicy,
            State(99),
        ] {
            for requested in [None, Some(true), Some(false)] {
                assert_eq!(action(state, requested), Action::Read);
            }
        }
    }

    #[test]
    fn controls_the_tray_task_declared_in_the_store_package() {
        let manifest = include_str!("../../../../../packaging/store/AppxManifest.xml");
        assert!(manifest.contains(&format!("TaskId=\"{TASK_ID}\"")));
    }
}
