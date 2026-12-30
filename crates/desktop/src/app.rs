use crate::{language::Language, model::*, tray};
use gpui::{
    App, Bounds, ClipboardItem, Context, Div, Entity, FontWeight, GraphicalEnvironment, KeyBinding,
    PathPromptOptions, QuitMode, SharedString, TitlebarOptions, Window, WindowBounds,
    WindowOptions, WindowingRequest, actions, div, prelude::*, px, rgb, size,
};
use gpui_component::{
    Disableable, Root, Sizable, Theme, ThemeMode,
    button::{Button, ButtonVariants},
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    spinner::Spinner,
    switch::Switch,
};
use gpui_kit_assets::IconName;
use rust_i18n::t;
use serde_json::{Value, json};
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    time::{Duration, Instant},
};

mod board;
mod closures;
mod detail;
mod forms;
mod navigation;

const APP_TITLE: &str = concat!("Peglane v", env!("CARGO_PKG_VERSION"));

const BG: u32 = 0xf5f7fb;
const WHITE: u32 = 0xffffff;
const INK: u32 = 0x162537;
const SUB: u32 = 0x536478;
const LINE: u32 = 0xdbe3eb;
const BLUE: u32 = 0x205dce;
const TINT: u32 = 0xeaf2ff;
const VIOLET: u32 = 0x6944b2;
const TEAL: u32 = 0x007863;
const RED: u32 = 0xb6332d;
const AMBER: u32 = 0x975315;

actions!(peglane, [Close, Quit]);

pub fn run(login: bool) {
    let app = gpui_platform::application()
        .with_assets(gpui_kit_assets::AllAssets)
        .with_quit_mode(QuitMode::Explicit);
    let app = if login {
        app.with_windowing(WindowingRequest::Headless)
    } else {
        app
    };
    let reopen = Rc::new(Cell::new(false));
    let request = reopen.clone();
    app.on_reopen(move |_| request.set(true));
    app.run(move |cx| {
        gpui_component::init(cx);
        // Use the OS preference while waiting for the daemon's saved choice.
        gpui_component::set_locale(Language::Auto.locale());
        Theme::change(ThemeMode::Light, None, cx);
        let theme = Theme::global_mut(cx);
        theme.colors.primary = rgb(BLUE).into();
        theme.colors.button_primary = rgb(BLUE).into();
        theme.colors.button_primary_hover = rgb(0x1b50b4).into();
        theme.colors.button_primary_active = rgb(0x184493).into();
        theme.colors.button_primary_foreground = rgb(WHITE).into();
        theme.colors.accent = rgb(TINT).into();
        theme.colors.accent_foreground = rgb(BLUE).into();
        theme.tokens = theme.colors.into();
        Theme::sync_base(cx);
        cx.on_action(|_: &Quit, cx| cx.quit());
        cx.on_action(|_: &Close, cx| {
            cx.defer(|cx| {
                if let Some(window) = cx.active_window() {
                    let _ = window.update(cx, |_, window, _| window.remove_window());
                }
            });
        });
        cx.bind_keys([
            KeyBinding::new("cmd-q", Quit, None),
            KeyBinding::new("cmd-w", Close, None),
        ]);

        let mut tray = tray::Tray::new();
        let resident = tray.is_ok();
        let screen = cx.new(|_| Screen::new(tray.as_ref().err().map(ToString::to_string)));
        let find = screen.downgrade();
        cx.intercept_keystrokes(move |event, window, cx| {
            if event.keystroke.key == "f"
                && event.keystroke.modifiers == gpui::Modifiers::secondary_key(cx)
            {
                let _ = find.update(cx, |app, cx| {
                    if app.page.has_cards()
                        && let Some(input) = &app.search
                    {
                        input.update(cx, |input, cx| {
                            input.focus(window, cx);
                            input.select_all(window, cx);
                        });
                        cx.stop_propagation();
                    }
                });
            }
        })
        .detach();
        let closing = screen.downgrade();
        cx.on_window_closed(move |cx, _| {
            if cx.windows().is_empty() {
                if !resident {
                    cx.quit();
                    return;
                }
                let _ = closing.update(cx, |app, _| {
                    // Text fields own window-specific IME/focus state.
                    app.select("");
                    app.search = None;
                    app.filters = CardFilters::default();
                    app.collapsed.clear();
                });
                cx.request_windowing(WindowingRequest::Headless).detach();
            }
        })
        .detach();
        if !login || !resident {
            show(screen.clone(), cx);
        }
        cx.spawn(async move |cx| {
            let mut activity = tray::Activity::default();
            loop {
                let mut open = reopen.replace(false);
                let mut quit = false;
                screen.update(cx, |app, cx| {
                    while let Some(action) = tray::next_action() {
                        match action {
                            tray::Action::Quit => quit = true,
                            tray::Action::Open => {
                                open = true;
                                app.navigate(Page::Board);
                            }
                            tray::Action::Inbox => {
                                open = true;
                                // A previous board search must not hide the target of a tray alert.
                                app.filters = CardFilters::default();
                                app.search = None;
                                app.collapsed.clear();
                                app.group = Group::Flat;
                                app.navigate(Page::Inbox);
                            }
                            tray::Action::Agents => {
                                open = true;
                                app.navigate(Page::Agents);
                            }
                            tray::Action::New => {
                                open = true;
                                app.navigate(Page::New);
                            }
                            tray::Action::Toggle => app.toggle(),
                        }
                        cx.notify();
                    }
                    app.tick(&mut activity, cx);
                    if let Ok(icon) = &mut tray
                        && let Err(e) = icon.refresh(
                            activity.with_error(app.has_error()),
                            app.data["paused"] == true,
                            &*rust_i18n::locale() == "ja",
                        )
                        && app.tray_error.is_none()
                    {
                        app.tray_error = Some(e.to_string());
                        cx.notify();
                    }
                });
                if quit {
                    cx.update(|cx| cx.quit());
                    break;
                }
                if open {
                    cx.update(|cx| show(screen.clone(), cx));
                }
                cx.background_executor()
                    .timer(Duration::from_millis(200))
                    .await;
            }
        })
        .detach();
    });
}

fn show(screen: Entity<Screen>, cx: &mut App) {
    if let Some(window) = cx.windows().into_iter().next() {
        cx.activate(true);
        let _ = window.update(cx, |_, window, _| window.activate_window());
        return;
    }
    if cx.graphical_environment().is_none() {
        let ready =
            cx.request_windowing(WindowingRequest::Windowed(GraphicalEnvironment::detect()));
        cx.spawn(async move |cx| match ready.await {
            Ok(_) => cx.update(|cx| open_window(screen, cx)),
            Err(e) => tray::notify(e.to_string()),
        })
        .detach();
    } else {
        open_window(screen, cx)
    }
}

fn open_window(screen: Entity<Screen>, cx: &mut App) {
    // Bounds::centered clamps the initial size to the visible work area.
    let bounds = Bounds::centered(None, size(px(1460.), px(840.)), cx);
    let opening = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(size(px(850.), px(560.)).min(&bounds.size)),
            titlebar: Some(TitlebarOptions {
                title: Some(APP_TITLE.into()),
                ..Default::default()
            }),
            ..Default::default()
        },
        move |window, cx| {
            #[cfg(windows)]
            set_title_icon(window);
            cx.new(|cx| Root::new(screen, window, cx))
        },
    );
    cx.spawn(async move |cx| match opening.await {
        Ok(_) => cx.update(|cx| cx.activate(true)),
        Err(e) => tray::notify(e.to_string()),
    })
    .detach();
}

#[cfg(windows)]
fn set_title_icon(window: &Window) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::{
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi},
            WindowsAndMessaging::{
                ICON_SMALL, IMAGE_ICON, LR_SHARED, LoadImageW, SM_CXSMICON, SM_CYSMICON,
                SendMessageW, WM_SETICON,
            },
        },
    };

    let Ok(handle) = HasWindowHandle::window_handle(window) else {
        return;
    };
    let RawWindowHandle::Win32(native) = handle.as_raw() else {
        return;
    };
    // Resource 1 remains the application and taskbar icon. Only the caption uses 2.
    const CAPTION_ICON: *const u16 = std::ptr::without_provenance(2);
    let hwnd = native.hwnd.get() as _;
    // SAFETY: GPUI owns this live HWND on the calling thread. LR_SHARED keeps the
    // module resource alive after the call and Windows manages its lifetime.
    unsafe {
        let dpi = GetDpiForWindow(hwnd);
        let icon = LoadImageW(
            GetModuleHandleW(std::ptr::null()),
            CAPTION_ICON,
            IMAGE_ICON,
            GetSystemMetricsForDpi(SM_CXSMICON, dpi),
            GetSystemMetricsForDpi(SM_CYSMICON, dpi),
            LR_SHARED,
        );
        if !icon.is_null() {
            SendMessageW(hwnd, WM_SETICON, ICON_SMALL as usize, icon as isize);
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Page {
    #[default]
    Board,
    Inbox,
    Agents,
    New,
    Settings,
}

impl Page {
    fn has_cards(self) -> bool {
        matches!(self, Self::Board | Self::Inbox)
    }

    fn title(self) -> &'static str {
        match self {
            Self::Board => "board",
            Self::Inbox => "inbox",
            Self::Agents => "agents",
            Self::New => "new",
            Self::Settings => "settings",
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq)]
enum Group {
    #[default]
    Flat,
    Pc,
    Repo,
}

#[derive(Default)]
struct SetupReport {
    verify_claude_mcp: BTreeSet<String>,
}

impl SetupReport {
    fn from_reply(reply: &Value) -> Self {
        Self {
            verify_claude_mcp: list(reply, "verify_claude_mcp")
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        }
    }

    fn summary_key(&self) -> &'static str {
        if self.verify_claude_mcp.is_empty() {
            "success"
        } else {
            "verify_claude_mcp"
        }
    }

    fn notice(&self, provider: &str, folder: &str) -> Option<&'static str> {
        (provider == "claude-code" && self.verify_claude_mcp.contains(folder)).then(|| {
            forms::tr(
                "既存の MCP サーバーを保持しました。このフォルダを CLAUDE_CONFIG_DIR に指定して claude mcp get peglane で確認し、Claude Code を再起動してください。",
                "Kept the existing MCP server. Set CLAUDE_CONFIG_DIR to this folder, run claude mcp get peglane, then restart Claude Code.",
            )
        })
    }
}

struct Screen {
    worker: Worker,
    data: Value,
    board_state: board::BoardState,
    card_index: CardIndex,
    installed: Vec<String>,
    setup: SetupReport,
    alerts: Notices,
    page: Page,
    settings_tab: forms::SettingsTab,
    filters: CardFilters,
    search: Option<Entity<InputState>>,
    group: Group,
    collapsed: BTreeSet<String>,
    selected: String,
    detail_card: Value,
    detail_cache: detail::DetailCache,
    fields: Option<forms::Fields>,
    pending_note: Option<forms::SubmittedNote>,
    confirm: Option<(&'static str, Value)>,
    error: Option<String>,
    tray_error: Option<String>,
    disconnected: Option<String>,
    flash: Option<(&'static str, Instant)>,
    refreshed: Option<IssueRefresh>,
    closures: closures::RecentClosures,
}

fn row() -> Div {
    div().flex().items_center().gap_2()
}
fn col() -> Div {
    div().flex().flex_col().gap_2()
}
fn wrap() -> Div {
    row().flex_wrap()
}
fn panel() -> Div {
    col()
        .flex_none()
        .bg(rgb(WHITE))
        .border_1()
        .border_color(rgb(LINE))
        .rounded_lg()
        .p_3()
}
fn title(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(17.))
        .font_weight(FontWeight::SEMIBOLD)
        .child(text.into())
}
fn small(text: impl Into<SharedString>) -> Div {
    div()
        .text_size(px(12.))
        .text_color(rgb(SUB))
        .child(text.into())
}
fn tag(text: impl Into<SharedString>, color: u32) -> Div {
    small(text)
        .text_color(rgb(color))
        .font_weight(FontWeight::SEMIBOLD)
        .px(px(6.))
        .line_height(px(20.))
        .rounded_md()
        .bg(rgb(match color {
            BLUE => TINT,
            TEAL => 0xdff7ef,
            VIOLET => 0xf1ebff,
            RED => 0xffebe9,
            AMBER => 0xfff2db,
            _ => BG,
        }))
}
fn btn(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    cx: &Context<Screen>,
    action: impl Fn(&mut Screen, &mut Context<Screen>) + 'static,
) -> Button {
    Button::new(id.into())
        .small()
        .label(label)
        .on_click(cx.listener(move |app, _, _, cx| {
            action(app, cx);
            cx.notify();
        }))
}
fn call(id: &'static str, action: &'static str, args: Value, cx: &Context<Screen>) -> Button {
    btn(id, t!(id).into_owned(), cx, move |app, _| {
        app.submit(action, args.clone())
    })
}

impl Screen {
    fn new(tray_error: Option<String>) -> Self {
        Self {
            worker: Worker::start(),
            data: Value::Null,
            board_state: Default::default(),
            card_index: Default::default(),
            alerts: Notices::new(),
            installed: Vec::new(),
            setup: SetupReport::default(),
            page: Page::Board,
            settings_tab: forms::SettingsTab::General,
            group: Group::Flat,
            filters: Default::default(),
            search: None,
            collapsed: BTreeSet::new(),
            selected: String::new(),
            detail_card: Value::Null,
            detail_cache: Default::default(),
            fields: None,
            pending_note: None,
            confirm: None,
            error: None,
            disconnected: None,
            tray_error,
            flash: None,
            refreshed: None,
            closures: Default::default(),
        }
    }
    fn navigate(&mut self, page: Page) {
        if self.page != page {
            self.collapsed.clear();
        }
        self.page = page;
        self.refreshed = None;
        self.select("");
        self.error = None;
    }
    fn select(&mut self, id: &str) {
        if self.selected != id {
            self.detail_card = Value::Null;
            self.detail_cache = Default::default();
        }
        self.worker.request_detail(id);
        if !id.is_empty() {
            self.error = None;
        }
        self.selected = id.to_owned();
        self.fields = None;
        self.confirm = None;
    }
    fn close_hidden_card(&mut self) {
        if self.page.has_cards()
            && !self.selected.is_empty()
            && !self
                .card_index
                .get(&self.data, &self.selected)
                .is_some_and(|card| self.filters.includes(card))
        {
            self.select("");
        }
    }
    fn submit(&mut self, method: &'static str, params: Value) {
        let note = self
            .fields
            .as_ref()
            .and_then(|fields| forms::SubmittedNote::capture(method, &params, fields.note_id()));
        if let Err(error) = self.worker.submit(method, params) {
            self.error = Some(error);
            return;
        }
        self.pending_note = note;
        self.error = None;
        if method == "install_skill" {
            self.installed.clear();
        }
        if method == "setup" {
            self.setup = SetupReport::default();
            self.flash = None;
        }
        if method == "refresh" {
            self.refreshed = None;
            self.flash = None;
        } else {
            self.confirm = None;
        }
    }
    fn toggle(&mut self) {
        self.submit("pause", json!({"paused": self.data["paused"] != true}));
    }
    fn has_error(&self) -> bool {
        self.disconnected.is_some()
            || self.error.is_some()
            || !list(&self.data, "warnings").is_empty()
    }
    fn inform(&mut self, key: &'static str) {
        // The settings snapshot can change the language after a successful save.
        self.flash = Some((key, Instant::now() + Duration::from_secs(4)));
    }
    fn apply_language(&mut self, language: Language) {
        let locale = language.locale();
        if &*rust_i18n::locale() != locale {
            gpui_component::set_locale(locale);
            self.search = None;
        }
    }
    fn tick(&mut self, activity: &mut tray::Activity, cx: &mut Context<Self>) {
        if self
            .flash
            .as_ref()
            .is_some_and(|(_, until)| *until < Instant::now())
        {
            self.flash = None;
            cx.notify();
        }
        let mut cards_changed = false;
        while let Some((method, reply)) = self.worker.next_reply() {
            if method == "snapshot" {
                match reply {
                    Ok(snapshot) => {
                        let reconnected = self.disconnected.take().is_some();
                        let full = snapshot.get("cards").is_some();
                        let Some(snapshot) = snapshot_update(&mut self.data, snapshot, reconnected)
                        else {
                            continue;
                        };
                        if self.data["settings"]["language"] != snapshot["settings"]["language"] {
                            self.apply_language(Language::read(&snapshot["settings"]));
                        }
                        if self.data["local_agents"] != snapshot["local_agents"] {
                            self.installed.clear();
                            self.setup = SetupReport::default();
                        }
                        if self.page == Page::Settings
                            && self.data["settings"] != snapshot["settings"]
                        {
                            self.fields = None;
                        }
                        if self.data.is_null() && snapshot["settings"]["configured"] == false {
                            self.settings_tab = forms::SettingsTab::Sync;
                            self.navigate(Page::Settings);
                        }
                        let rebuilt = self.card_index.update(&snapshot);
                        if rebuilt {
                            self.board_state.invalidate(&snapshot, &self.card_index);
                        }
                        let alerts = updated_notices(&snapshot, (!rebuilt).then_some(&self.alerts));
                        if self.alerts != alerts {
                            *activity = tray::Activity::new(&alerts);
                        }
                        let changed: BTreeSet<_> = alerts
                            .difference(&self.alerts)
                            .map(|(kind, _)| *kind)
                            .collect();
                        for kind in changed {
                            let key = format!("notice.{kind}");
                            tray::notify(t!(&key).into_owned());
                        }
                        self.alerts = alerts;
                        // A late event can change history without changing the
                        // last update time. Use the daemon's version instead.
                        let new_version =
                            reconnected || self.data["cards_version"] != snapshot["cards_version"];
                        self.data = snapshot;
                        cards_changed |= full;
                        self.close_hidden_card();
                        if full
                            && new_version
                            && self
                                .card_index
                                .get(&self.data, &self.selected)
                                .is_some_and(|card| card["thread_count"].is_u64())
                        {
                            self.worker.request_detail(&self.selected);
                        }
                    }
                    Err(e) => self.disconnected = Some(e),
                }
            } else if method == "task_get" {
                match reply {
                    Ok(mut reply) if reply["card"]["id"] == self.selected => {
                        self.detail_card = reply["card"].take();
                        if !list(&reply, "missing").is_empty() {
                            self.error = Some(t!("missing_files").into_owned());
                        }
                    }
                    Err(e) => self.error = Some(e),
                    _ => {}
                }
            } else {
                if let Some(note) = self.pending_note.take()
                    && let Some(fields) = &mut self.fields
                {
                    fields.note_reply(note, method, reply.is_ok(), &self.selected, cx);
                }
                match reply {
                    Ok(reply) if method == "setup" => {
                        self.setup = SetupReport::from_reply(&reply);
                        self.inform(self.setup.summary_key());
                    }
                    Ok(reply) if method == "refresh" => {
                        if self.page == Page::Board {
                            self.refreshed = IssueRefresh::from_reply(&reply);
                            if self.refreshed.is_none() {
                                self.error = Some(t!("refresh_unsupported").into_owned());
                            }
                        }
                    }
                    Err(reason) if method == "refresh" => {
                        self.error = Some(t!("refresh_failed", reason = reason).into_owned());
                    }
                    Ok(reply) if matches!(method, "github_connect" | "github_disconnect") => {
                        self.data["github"] = reply["github"].clone();
                        self.inform(if method == "github_connect" {
                            "github_connected"
                        } else {
                            "github_disconnected"
                        });
                    }
                    Err(reason) if matches!(method, "github_connect" | "github_disconnect") => {
                        self.error = Some(t!("github_failed", reason = reason).into_owned());
                    }
                    Ok(reply) => {
                        if method == "install_skill" {
                            self.installed = list(&reply, "paths")
                                .iter()
                                .filter_map(Value::as_str)
                                .map(str::to_owned)
                                .collect();
                        }
                        if method == "request_create" && self.page == Page::New {
                            self.navigate(Page::Board);
                        }
                        self.inform("success");
                    }
                    Err(e) => self.error = Some(e),
                }
            }
            cx.notify();
        }
        // Midnight can pass without a new card revision.
        let now = chrono::Local::now();
        if cards_changed || self.closures.day != now.date_naive() {
            self.closures = closures::RecentClosures::new(list(&self.data, "cards"), now);
            cx.notify();
        }
    }
}

impl Render for Screen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut body = col()
            .gap_0()
            .size_full()
            .bg(rgb(BG))
            .text_color(rgb(INK))
            .text_size(px(14.));
        if self.data.is_null() {
            let startup = body.items_center().justify_center().gap_3().px_6();
            if let Some(error) = &self.disconnected {
                return startup
                    .child(title("Peglane"))
                    .child(div().text_color(rgb(RED)).child(error.clone()));
            }
            return startup
                .child(Spinner::new().with_size(px(32.)).color(rgb(BLUE).into()))
                .child(title("Peglane"))
                .child(
                    div()
                        .text_color(rgb(SUB))
                        .child(t!("connecting").into_owned()),
                );
        }
        let has_detail = self.card_index.get(&self.data, &self.selected).is_some();
        if self.fields.is_none() && (has_detail || matches!(self.page, Page::New | Page::Settings))
        {
            self.fields = Some(forms::Fields::new(self, window, cx));
        } else if let Some(fields) = &mut self.fields {
            fields.clear_sent_note(window, cx);
        }
        for message in [&self.disconnected, &self.tray_error, &self.error]
            .into_iter()
            .flatten()
        {
            body = body.child(
                div()
                    .bg(rgb(0xffeae7))
                    .text_color(rgb(RED))
                    .p_2()
                    .child(message.clone()),
            );
        }
        for warning in list(&self.data, "warnings") {
            body = body.child(
                div()
                    .bg(rgb(0xfff3da))
                    .text_color(rgb(AMBER))
                    .p_2()
                    .child(warning.as_str().unwrap_or("").to_owned()),
            );
        }
        let mut workspace = col().gap_0().flex_1().min_w_0().h_full();
        let sidebar;
        if self.page.has_cards() {
            self.ensure_search(window, cx);
            let results = self.card_index.results_with_refresh(
                &self.data,
                &self.filters,
                self.page == Page::Inbox,
                self.refreshed.as_ref(),
            );
            sidebar = self.sidebar(Some(&results), cx);
            workspace = workspace
                .child(self.header(Some(&results), cx))
                .child(self.board(results.cards, cx));
        } else {
            sidebar = self.sidebar(None, cx);
            workspace = workspace.child(self.header(None, cx));
            workspace = if self.page == Page::Agents {
                workspace.child(self.agents())
            } else {
                workspace.child(self.form(cx))
            };
        }
        body.child(
            div()
                .flex()
                .flex_1()
                .min_h_0()
                .child(sidebar)
                .child(workspace)
                .when(has_detail, |view| view.child(self.detail(cx))),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn setup_notice_marks_only_the_claude_folders_that_need_verification() {
        let ordinary = SetupReport::from_reply(&json!({"ok":true,"claude":"Restart Claude Code"}));
        assert_eq!(ordinary.summary_key(), "success");
        assert!(ordinary.notice("claude-code", "work").is_none());

        for folders in [vec!["work"], vec!["work", "個人 用"]] {
            let report = SetupReport::from_reply(&json!({"ok":true,"verify_claude_mcp":folders}));
            assert_eq!(report.summary_key(), "verify_claude_mcp");
            for folder in folders {
                let notice = report.notice("claude-code", folder).unwrap();
                assert!(notice.contains("claude mcp get peglane"));
                assert!(report.notice("codex", folder).is_none());
            }
            assert!(report.notice("claude-code", "elsewhere").is_none());
        }
    }
}
