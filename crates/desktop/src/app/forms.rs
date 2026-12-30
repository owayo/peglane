use super::*;
use gpui_component::{Size, button::Toggle};

#[cfg(windows)]
mod startup;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum SettingsTab {
    General,
    Sync,
    Github,
    Agents,
}

fn section(icon: IconName, label: &'static str) -> Div {
    panel().p_5().gap_3().child(
        row()
            .gap_3()
            .child(div().text_size(px(18.)).text_color(rgb(BLUE)).child(icon))
            .child(title(label)),
    )
}

fn hint(label: &'static str) -> Div {
    small(label).text_size(px(13.)).line_height(px(20.))
}

pub(super) fn tr(ja: &'static str, en: &'static str) -> &'static str {
    if &*rust_i18n::locale() == "ja" {
        ja
    } else {
        en
    }
}

fn field(label: &'static str, input: &Entity<InputState>) -> Div {
    col()
        .gap_1()
        .min_w_0()
        .child(small(label))
        .child(Input::new(input).aria_label(label))
}

fn multiline(label: &'static str, input: &Entity<TextareaState>) -> Div {
    col()
        .gap_1()
        .min_w_0()
        .child(small(label))
        .child(Textarea::new(input).aria_label(label))
}

struct Preferences {
    name: Entity<InputState>,
    emoji: Entity<InputState>,
    key: Entity<InputState>,
    token: Entity<InputState>,
    use_gh: bool,
    repos: Entity<TextareaState>,
    roots: Entity<TextareaState>,
    peers: Entity<TextareaState>,
    language: Language,
    notify: bool,
    #[cfg(windows)]
    startup: Option<Entity<startup::Startup>>,
    confirm_group: bool,
}

struct Request {
    title: Entity<InputState>,
    repo: Entity<InputState>,
    parent: Entity<InputState>,
    files: Vec<String>,
}

pub(super) struct SubmittedNote<Id = gpui::EntityId> {
    method: &'static str,
    card: String,
    input: Id,
    text: String,
}

impl<Id: PartialEq> SubmittedNote<Id> {
    pub(super) fn capture(method: &'static str, params: &Value, input: Id) -> Option<Self> {
        if !matches!(method, "comment" | "task_handoff") {
            return None;
        }
        Some(Self {
            method,
            card: params["card"].as_str()?.to_owned(),
            input,
            text: params["note"].as_str()?.to_owned(),
        })
    }

    fn matches(&self, method: &str, success: bool, card: &str, input: Id, text: &str) -> bool {
        success
            && self.method == method
            && self.card == card
            && self.input == input
            && self.text == text
    }
}

pub(super) struct Fields {
    prefs: Option<Preferences>,
    request: Option<Request>,
    note: Entity<TextareaState>,
    sent_note: Option<String>,
    to: Value,
}

impl Fields {
    pub(super) fn new(app: &Screen, window: &mut Window, cx: &mut Context<Screen>) -> Self {
        let settings = &app.data["settings"];
        let prefs = (app.page == Page::Settings).then(|| {
            let mut text_input = |key: &str| {
                let input = cx.new(|cx| {
                    InputState::new(window, cx).default_value(s(settings, key).to_owned())
                });
                cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                })
                .detach();
                input
            };
            let name = text_input("name");
            let emoji = text_input("emoji");
            let mut lines_input = |key: &str, placeholder: &'static str| {
                let text = list(settings, key)
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join("\n");
                let input = cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .auto_grow(2, 6)
                        .placeholder(placeholder)
                        .default_value(text)
                });
                cx.subscribe(&input, |_, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                })
                .detach();
                input
            };
            Preferences {
                name,
                emoji,
                repos: lines_input("repos", "owner/repo"),
                roots: lines_input(
                    "roots",
                    if cfg!(windows) {
                        r"C:\GitHub"
                    } else {
                        "/Users/me/GitHub"
                    },
                ),
                peers: lines_input("manual_peers", "192.168.1.20"),
                key: cx.new(|cx| InputState::new(window, cx).masked(true)),
                use_gh: app.data["github"]["method"] == "gh",
                token: cx.new(|cx| {
                    InputState::new(window, cx)
                        .masked(true)
                        .placeholder("github_pat_…")
                }),
                language: Language::read(settings),
                notify: settings["notify_waiting"] == true,
                #[cfg(windows)]
                startup: startup::Startup::for_window(window, cx),
                confirm_group: false,
            }
        });
        let request = (app.page == Page::New).then(|| Request {
            title: cx.new(|cx| InputState::new(window, cx)),
            repo: cx.new(|cx| InputState::new(window, cx).placeholder("owner/repo")),
            parent: cx.new(|cx| InputState::new(window, cx).placeholder("owner/repo#123")),
            files: Vec::new(),
        });
        let to = list(&app.data, "cards")
            .iter()
            .find(|c| c["id"] == app.selected)
            .map(|c| &c["to"])
            .filter(|to| to.is_object())
            .cloned()
            .unwrap_or_else(|| json!({}));
        let rows = if app.page == Page::New { 5 } else { 3 };
        Self {
            prefs,
            request,
            note: cx.new(|cx| TextareaState::new(window, cx).auto_grow(rows, 12)),
            sent_note: None,
            to,
        }
    }

    pub(super) fn note(&self, cx: &Context<Screen>) -> String {
        self.note.read(cx).value().to_string()
    }

    pub(super) fn note_id(&self) -> gpui::EntityId {
        self.note.entity_id()
    }

    pub(super) fn note_reply(
        &mut self,
        submitted: SubmittedNote,
        method: &str,
        success: bool,
        card: &str,
        cx: &Context<Screen>,
    ) {
        if submitted.matches(method, success, card, self.note_id(), &self.note(cx)) {
            self.sent_note = Some(submitted.text);
        }
    }

    pub(super) fn clear_sent_note(&mut self, window: &mut Window, cx: &mut Context<Screen>) {
        // set_value needs the window. Recheck for edits since the reply arrived.
        if let Some(text) = self.sent_note.take()
            && text == self.note(cx)
        {
            self.note
                .update(cx, |input, cx| input.set_value("", window, cx));
        }
    }

    pub(super) fn note_control(&self, cx: &Context<Screen>) -> Div {
        let note = self.note.clone();
        let template = Button::new("template")
            .small()
            .label(t!("handoff_template").into_owned())
            .on_click(cx.listener(move |_, _, window, cx| {
                note.update(cx, |input, cx| {
                    let existing = input.value();
                    let template = t!("template");
                    let text = if existing.is_empty() {
                        template.into_owned()
                    } else {
                        format!("{existing}\n\n{template}")
                    };
                    input.set_value(text, window, cx);
                });
            }));
        col()
            .child(multiline(
                tr("コメント・引き継ぎメモ", "Comment or handoff note"),
                &self.note,
            ))
            .child(row().child(template))
    }

    pub(super) fn destination(&self, _: &Context<Screen>) -> Value {
        let mut to = json!({});
        for key in ["node", "os", "provider"] {
            let value = s(&self.to, key);
            if !value.is_empty() && value != "any" {
                to[key] = json!(value);
            }
        }
        to
    }

    pub(super) fn destination_controls(&self, app: &Screen, cx: &Context<Screen>) -> Div {
        let any = tr("指定なし", "Any");
        let choice = |key: &'static str, value: &str, label: &str| {
            let selected = s(&self.to, key);
            let active = selected == value || (selected == "any" && value.is_empty());
            let value = value.to_owned();
            btn(
                format!("to-{key}-{value}"),
                label.to_owned(),
                cx,
                move |app, _| {
                    if let Some(fields) = &mut app.fields {
                        fields.to[key] = json!(value);
                        // Selecting a specific PC determines the OS and vice versa.
                        if !value.is_empty() && key != "provider" {
                            fields.to[if key == "os" { "node" } else { "os" }] = Value::Null;
                        }
                    }
                },
            )
            .when(active, |b| b.primary())
        };
        let mut nodes = wrap().child(small("PC")).child(choice("node", "", any));
        let mut seen = BTreeSet::new();
        for node in std::iter::once(&app.data["settings"]).chain(list(&app.data, "peers")) {
            let id = s(node, "node_id");
            if !id.is_empty() && seen.insert(id) {
                nodes = nodes.child(choice("node", id, &device_label(node)));
            }
        }
        let previous = s(&self.to, "node");
        if !previous.is_empty() && !seen.contains(previous) {
            nodes = nodes.child(choice("node", previous, previous));
        }
        col()
            .child(
                wrap()
                    .child(small("OS"))
                    .child(choice("os", "", any))
                    .child(choice("os", "windows", "Windows"))
                    .child(choice("os", "macos", "macOS")),
            )
            .child(nodes)
            .child(
                wrap()
                    .child(small("AI"))
                    .child(choice("provider", "", any))
                    .child(choice("provider", "claude-code", "Claude Code"))
                    .child(choice("provider", "codex", "Codex")),
            )
    }
}

fn lines(text: &str) -> Vec<&str> {
    text.lines()
        .map(str::trim)
        .filter(|v| !v.is_empty())
        .collect()
}

impl Preferences {
    fn changes(&self, settings: &Value, cx: &Context<Screen>) -> Value {
        let mut values = json!({
            "name":self.name.read(cx).value().trim(),
            "emoji":self.emoji.read(cx).value().trim(),
            "language":self.language.key(),
            "notify_waiting":self.notify,
        });
        for (key, input) in [
            ("repos", &self.repos),
            ("roots", &self.roots),
            ("manual_peers", &self.peers),
        ] {
            values[key] = json!(lines(&input.read(cx).value()));
        }
        values
            .as_object_mut()
            .unwrap()
            .retain(|k, v| settings[k] != *v);
        values
    }
}

impl Screen {
    pub(super) fn form(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let fields = self
            .fields
            .as_ref()
            .expect("form fields initialized before rendering");
        let mut sections = col().gap_4().w_full().max_w(px(820.)).flex_none();
        let mut view = col().gap_0().flex_1().min_h_0();
        if let Some(prefs) = &fields.prefs {
            let tabs = [
                (
                    SettingsTab::General,
                    "tab-general",
                    IconName::Monitor,
                    tr("この PC", "This PC"),
                ),
                (
                    SettingsTab::Sync,
                    "tab-sync",
                    IconName::Network,
                    tr("同期グループ", "Sync group"),
                ),
                (
                    SettingsTab::Github,
                    "tab-github",
                    IconName::FolderGit2,
                    "GitHub",
                ),
                (
                    SettingsTab::Agents,
                    "tab-agents",
                    IconName::Bot,
                    tr("AI との接続", "Agent integration"),
                ),
            ];
            view = view.child(
                wrap()
                    .flex_none()
                    .px_4()
                    .py_2()
                    .bg(rgb(WHITE))
                    .border_b_1()
                    .border_color(rgb(LINE))
                    .children(tabs.map(|(tab, id, icon, label)| {
                        Toggle::new(id)
                            .icon(icon)
                            .gap_2()
                            .label(label)
                            .checked(tab == self.settings_tab)
                            .on_click(cx.listener(move |app, _, window, cx| {
                                if app.settings_tab == tab {
                                    return;
                                }
                                let prefs = app.prefs_mut();
                                prefs
                                    .token
                                    .update(cx, |input, cx| input.set_value("", window, cx));
                                prefs
                                    .key
                                    .update(cx, |input, cx| input.set_value("", window, cx));
                                prefs.confirm_group = false;
                                app.confirm = None;
                                app.settings_tab = tab;
                                app.error = None;
                                cx.notify();
                            }))
                    })),
            );
            sections = match self.settings_tab {
                SettingsTab::General => sections.child(self.preferences_panel(prefs, cx)),
                SettingsTab::Sync => sections.child(self.group_panel(prefs, cx))
                    .child(self.registered_peers(cx))
                    .child(section(IconName::Cable, tr("手動の接続先", "Manual peers"))
                        .child(hint(tr("VPN などで PC が自動検出されないときだけ、相手のプライベート IP を 1 行ずつ入力します。", "If discovery fails, enter each computer’s private IP address on a separate line.")))
                        .child(multiline(tr("プライベート IP（任意）", "Private IP addresses (optional)"), &prefs.peers))),
                SettingsTab::Github => sections.child(self.github_panel(prefs, cx))
                    .child(section(IconName::FolderGit2, tr("Issue の自動同期", "Automatic issue sync"))
                        .child(hint(tr("登録したリポジトリの未解決の Issue を定期的に取り込みます。自分が作成した Issue を手動で取得するだけなら、空欄で構いません。", "Peglane periodically imports open issues from these repositories. Leave this blank to fetch only the issues you created with Refresh issues.")))
                        .child(multiline(tr("監視リポジトリ（owner/repo を 1 行ずつ）", "Watched repositories (one owner/repo per line)"), &prefs.repos))),
                SettingsTab::Agents => sections.child(self.agents_panel(cx)),
            };
        } else if let Some(request) = &fields.request {
            sections = sections.child(self.request_panel(fields, request, cx));
        }
        view.child(
            col()
                .id(("form", self.settings_tab as usize))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .items_center()
                .p_5()
                .child(sections),
        )
    }

    pub(super) fn settings_actions(&self, cx: &Context<Self>) -> Div {
        let prefs = self.fields.as_ref().unwrap().prefs.as_ref().unwrap();
        let changed = prefs
            .changes(&self.data["settings"], cx)
            .as_object()
            .is_some_and(|changes| !changes.is_empty());
        let valid = peglane_cli::valid_emoji(prefs.emoji.read(cx).value().trim());
        row()
            .when(!valid, |el| {
                el.child(
                    small(tr(
                        "「この PC」で絵文字を 1 つだけ指定してください",
                        "Choose one emoji in This PC",
                    ))
                    .text_color(rgb(RED)),
                )
            })
            .when(changed && valid, |el| {
                el.child(small(tr("未保存の変更", "Unsaved changes")).text_color(rgb(AMBER)))
            })
            .child(
                btn(
                    "save-settings",
                    tr("設定を保存", "Save settings"),
                    cx,
                    |app, cx| {
                        let prefs = app.fields.as_ref().unwrap().prefs.as_ref().unwrap();
                        let changes = prefs.changes(&app.data["settings"], cx);
                        app.submit("settings", changes);
                    },
                )
                .icon(IconName::Save)
                .with_size(Size::Medium)
                .primary()
                .disabled(!changed || !valid || self.worker.busy()),
            )
    }

    fn prefs_mut(&mut self) -> &mut Preferences {
        self.fields.as_mut().unwrap().prefs.as_mut().unwrap()
    }

    fn change_group(&mut self, create: bool, cx: &Context<Self>) {
        let settings = &self.data["settings"];
        let prefs = self.fields.as_ref().unwrap().prefs.as_ref().unwrap();
        let key = prefs.key.read(cx).value();
        if !create && key.trim().is_empty() {
            self.error =
                Some(tr("参加キーを貼り付けてください。", "Paste a group key first.").into());
            return;
        }
        let mut params = prefs.changes(settings, cx);
        params["group_key"] = json!(if create { "" } else { key.trim() });
        self.submit("settings", params);
    }

    fn registered_peers(&self, cx: &Context<Self>) -> Div {
        let mut area = section(IconName::Monitor, tr("登録済みの PC", "Registered PCs"));
        let mut peers = list(&self.data, "peers")
            .iter()
            .filter(|p| !s(p, "node_id").is_empty())
            .peekable();
        if peers.peek().is_none() {
            return area.child(hint(tr(
                "まだ他の PC と接続していません。",
                "No other computers are registered.",
            )));
        }
        let paused = self.data["paused"] == true;
        area = area.child(hint(if paused {
            tr(
                "接続状態を確認するには、同期を再開してください。",
                "Resume sync to check which computers are online.",
            )
        } else {
            tr(
                "使わなくなった PC を外すと、この PC での着手時に応答を待ちません。手動の接続先にある場合は、先にアドレスを消して設定を保存してください。",
                "Remove a retired PC to stop waiting for it when claiming work here. If listed under Manual peers, delete its address and save settings first.",
            )
        }));
        for peer in peers {
            let id = s(peer, "node_id");
            let online = peer["online"] == true;
            let status = if paused {
                tag(tr("同期停止中", "Sync paused"), SUB)
            } else if online {
                tag(tr("接続中", "Online"), TEAL)
            } else {
                tag(tr("オフライン", "Offline"), SUB)
            };
            let mut actions = wrap()
                .child(
                    small(device_label(peer))
                        .text_size(px(14.))
                        .text_color(rgb(INK)),
                )
                .child(status)
                .child(small(s(peer, "address").to_owned()));
            let mut entry = col().gap_1();
            if !online && !paused {
                let args = json!({"node_id":id});
                let confirming = self
                    .confirm
                    .as_ref()
                    .is_some_and(|(method, p)| *method == "forget_peer" && *p == args);
                if confirming {
                    actions = actions.child(btn(
                        format!("cancel-forget-{id}"),
                        tr("キャンセル", "Cancel"),
                        cx,
                        |app, _| app.confirm = None,
                    ));
                }
                let label = if confirming {
                    tr("この PC の登録から外す", "Remove from this PC")
                } else {
                    tr("登録を外す", "Remove")
                };
                actions = actions.child(
                    btn(format!("forget-{id}"), label, cx, move |app, _| {
                        if confirming {
                            app.submit("forget_peer", args.clone());
                        } else {
                            app.confirm = Some(("forget_peer", args.clone()));
                        }
                    })
                    .disabled(self.worker.busy()),
                );
                if confirming {
                    entry = entry.child(hint(tr(
                        "カードの担当や履歴は残ります。再接続すると再び登録されます。",
                        "Claims and history stay on the board. Reconnecting registers this PC again.",
                    )));
                }
            }
            area = area.child(entry.child(actions).child(small(id.to_owned())));
        }
        area
    }

    fn group_panel(&self, prefs: &Preferences, cx: &Context<Self>) -> Div {
        let settings = &self.data["settings"];
        let configured = settings["configured"] == true;
        let mut group = section(IconName::Network, tr("同期グループ", "Sync group"));
        if configured {
            group = group.child(hint(tr(
                "別の PC を追加するには、参加キーをコピーして、追加する PC の「キーで参加」に使います。自分が管理する PC だけに共有してください。",
                "To add a computer, copy the group key and use Join with key on that computer. Share it only with computers you control.",
            ))).child(
                wrap()
                    .child(tag(device_label(settings), TEAL))
                    .child(btn(
                        "copy-key",
                        tr("参加キーをコピー", "Copy group key"),
                        cx,
                        |app, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(
                                s(&app.data["settings"], "group_key").to_owned(),
                            ));
                            app.inform("copied_group_key");
                        },
                    ))
                    .child(btn(
                        "change-group",
                        if prefs.confirm_group {
                            tr("キャンセル", "Cancel")
                        } else {
                            tr("グループを変更", "Change group")
                        },
                        cx,
                        |app, _| {
                            let prefs = app.prefs_mut();
                            prefs.confirm_group = !prefs.confirm_group;
                        },
                    )),
            );
            if !prefs.confirm_group {
                return group;
            }
            group = group.child(
                small(tr(
                    "変更すると、現在のグループとの同期が止まります。",
                    "Changing groups stops sync with the current group.",
                ))
                .text_color(rgb(AMBER)),
            );
        }
        group
            .child(
                col()
                    .items_start()
                    .gap_2()
                    .bg(rgb(BG))
                    .p_3()
                    .rounded_lg()
                    .child(title(tr("最初の PC で始める", "Start on this PC")))
                    .child(hint(tr(
                        "新しいグループを作ると、ほかの PC で使える参加キーが発行されます。",
                        "Create a new group to get a key for your other computers.",
                    )))
                    .child(
                        btn(
                            "create-group",
                            tr("グループを作成", "Create group"),
                            cx,
                            |app, cx| app.change_group(true, cx),
                        )
                        .with_size(Size::Medium)
                        .primary()
                        .disabled(self.worker.busy()),
                    ),
            )
            .child(
                col()
                    .p_3()
                    .gap_2()
                    .child(title(tr(
                        "既存のグループに参加する",
                        "Join an existing group",
                    )))
                    .child(hint(tr(
                        "1 台目の PC からコピーした参加キーを貼り付けます。",
                        "Paste the group key from your first computer.",
                    )))
                    .child(field(tr("参加キー", "Group key"), &prefs.key))
                    .child(
                        row().child(
                            btn(
                                "join-group",
                                tr("キーで参加", "Join with key"),
                                cx,
                                |app, cx| app.change_group(false, cx),
                            )
                            .with_size(Size::Medium)
                            .disabled(self.worker.busy()),
                        ),
                    ),
            )
            .child(small(tr(
                "作成・参加すると、この PC の未保存の設定も反映されます。",
                "Creating or joining a group also saves pending settings on this PC.",
            )))
    }

    fn github_panel(&self, prefs: &Preferences, cx: &Context<Self>) -> Div {
        let github = &self.data["github"];
        let login = s(github, "login");
        let linked = !login.is_empty();
        let cli_active = github["method"] == "gh";
        let switching = linked && cli_active != prefs.use_gh;
        let mut account = section(IconName::Link, tr("GitHub アカウント", "GitHub account"));
        if linked {
            let method = if cli_active { "GitHub CLI" } else { "PAT" };
            account = account.child(
                wrap()
                    .child(tag(format!("@{login} · {method}"), TEAL))
                    .child(hint(tr("この PC で連携中", "Connected on this PC")))
                    .child(div().flex_1())
                    .child(call("github_disconnect", "github_disconnect", json!({}), cx)
                        .disabled(self.worker.busy())),
            ).child(hint(if cli_active {
                tr("連携を解除しても GitHub CLI のログインと取得済みのカードは残ります。",
                   "Disconnecting keeps existing cards and leaves GitHub CLI signed in.")
            } else {
                tr("解除するとこの PC からトークンを削除します。取得済みのカードは残ります。",
                   "Disconnecting removes the token from this PC. Existing cards stay on the board.")
            }));
        } else {
            account = account.child(hint(tr(
                "「Issue を更新」に使う連携方法を選びます。どちらも GitHub からの読み取り専用です。",
                "Choose how to connect for Refresh issues. Peglane only reads from GitHub with either method.",
            )));
        }
        if github["store_error"] == true {
            account = account.child(
                hint(tr(
                    "OS の資格情報ストアを開けません。アクセスを確認して再接続してください。",
                    "Cannot access the OS credential store. Check access and reconnect.",
                ))
                .text_color(rgb(RED)),
            );
        }
        let options = [
            (
                false,
                "pat",
                tr("個人アクセストークン（PAT）", "Personal access token (PAT)"),
            ),
            (true, "gh", "GitHub CLI (gh)"),
        ];
        let methods = wrap().children(options.map(|(gh, id, label)| {
            Toggle::new(id)
                .label(label)
                .checked(prefs.use_gh == gh)
                .disabled(self.worker.busy())
                .on_click(cx.listener(move |app, _, window, cx| {
                    let prefs = app.prefs_mut();
                    if prefs.use_gh != gh {
                        prefs.use_gh = gh;
                        prefs
                            .token
                            .update(cx, |input, cx| input.set_value("", window, cx));
                        app.error = None;
                        cx.notify();
                    }
                }))
        }));
        let label = if switching {
            tr("切り替える", "Switch connection")
        } else if linked {
            tr("連携を更新", "Update connection")
        } else {
            tr("連携する", "Connect GitHub")
        };
        let panel = col().bg(rgb(BG)).p_4().rounded_lg().gap_3();
        let content = if prefs.use_gh {
            panel
                .child(title(tr("GitHub CLI でログイン済みのアカウントを使う", "Use your GitHub CLI account")))
                .child(hint(tr(
                    "未ログインの場合はターミナルで gh auth login を実行してください。アカウントを変えたときは「連携を更新」を押します。",
                    "Run gh auth login in a terminal if needed. Select Update connection after switching GitHub CLI accounts.",
                )))
                .when(switching, |el| el.child(hint(tr(
                    "接続に成功すると、Peglane に保存した PAT を削除します。",
                    "Once connected, Peglane removes the saved PAT.",
                )).text_color(rgb(AMBER))))
                .child(row().child(btn("github-cli-connect",label,cx,|app,_| {
                    app.submit("github_connect",json!({"method":"gh"}));
                }).with_size(Size::Medium).primary().disabled(self.worker.busy())))
        } else {
            self.pat_panel(panel, label, prefs, cx)
        };
        account.child(methods).child(content)
    }

    fn pat_panel(
        &self,
        panel: Div,
        label: &'static str,
        prefs: &Preferences,
        cx: &Context<Self>,
    ) -> Div {
        let create = btn(
            "new-token", tr("発行ページを開く", "Open token settings"), cx,
            |_, cx| cx.open_url("https://github.com/settings/personal-access-tokens/new?name=Peglane&issues=read&pull_requests=read"),
        ).icon(IconName::ExternalLink);
        let connect = Button::new("github-connect")
            .label(label)
            .primary()
            .disabled(self.worker.busy())
            .on_click(cx.listener(|app, _, window, cx| {
                let input = app.prefs_mut().token.clone();
                let token = input.read(cx).value();
                if token.trim().is_empty() {
                    app.error = Some(
                        tr(
                            "個人アクセストークンを貼り付けてください。",
                            "Paste a personal access token first.",
                        )
                        .into(),
                    );
                } else {
                    app.submit(
                        "github_connect",
                        json!({"method":"pat","token":token.trim()}),
                    );
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                }
                cx.notify();
            }));
        panel
            .child(wrap().justify_between()
                .child(title(tr("1. GitHub でトークンを作成", "1. Create a token on GitHub")))
                .child(create))
            .child(hint(tr(
                "対象のリポジトリを選び、Issues と Pull requests を Read-only にした Fine-grained token を作成します。",
                "Select the repositories and grant read-only access to Issues and Pull requests on a fine-grained token.",
            )))
            .child(field(tr(
                "2. 個人アクセストークンを貼り付け", "2. Paste your personal access token",
            ), &prefs.token))
            .child(wrap().child(connect).child(small(tr(
                "接続を確認後、この PC の資格情報ストアに保存します。",
                "After verification the token is saved in this computer’s credential store.",
            ))))
    }

    fn agents_panel(&self, cx: &Context<Self>) -> Div {
        let mut area = section(IconName::Bot, tr("AI との接続", "Agent integration"))
            .child(hint(tr(
                "設定フォルダを追加し、個別または AI ごとにまとめて登録できます。一覧から外してもファイルは残ります。登録後は AI を再起動してください。",
                "Add folders and set them up individually or together for each agent. Removing a folder keeps its files. Restart the agent after setup.",
            )));
        #[cfg(target_os = "macos")]
        {
            area = area.child(small(tr(
                "隠しフォルダは選択画面で ⌘⇧G を押し、~/.claude-private などのパスを入力します。",
                "For a hidden folder, press ⌘⇧G in the picker and enter a path such as ~/.claude-private.",
            )));
        }
        for provider in ["claude-code", "codex"] {
            area = area.child(self.agent_controls(provider, cx));
        }
        for path in &self.installed {
            area = area.child(small(path.clone()).text_color(rgb(TEAL)));
        }
        area
    }

    fn agent_controls(&self, provider: &'static str, cx: &Context<Self>) -> Div {
        let agent = &self.data["local_agents"][provider];
        let folders = list(agent, "folders");
        let unknown = self.disconnected.is_some() || !agent["installed"].is_boolean();
        let installed = !unknown && agent["installed"] == true;
        let busy = self.worker.busy();
        let mut heading = wrap().child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .child(provider_name(provider)),
        );
        if unknown {
            heading = heading.child(tag(tr("検出できません", "Detection unavailable"), AMBER));
        } else if !installed {
            heading = heading.child(tag(
                tr("PATH に CLI が見つかりません", "CLI not found on PATH"),
                SUB,
            ));
        }
        heading = heading.child(
            btn(
                format!("folder-{provider}"),
                tr("フォルダを追加", "Add folders"),
                cx,
                move |app, cx| app.choose_agent_folder(provider, cx),
            )
            .icon(IconName::Plus)
            .disabled(busy || !installed || folders.is_empty()),
        );
        if !folders.is_empty() && folders.iter().all(|row| row["custom"] == true) {
            heading = heading.child(
                btn(
                    format!("default-{provider}"),
                    tr("既定を追加", "Add default"),
                    cx,
                    move |app, _| {
                        app.submit(
                            "set_agent_folder",
                            json!({"provider":provider,"add":[null]}),
                        )
                    },
                )
                .disabled(busy || unknown),
            );
        }
        let mut area = col()
            .gap_3()
            .border_t_1()
            .border_color(rgb(LINE))
            .pt_4()
            .child(heading);
        if folders.is_empty() && !unknown {
            return area.child(hint(tr(
                "デーモンを更新してください。",
                "Update the Peglane daemon.",
            )));
        }
        if folders.len() > 1 {
            let all = folders
                .iter()
                .map(|row| row["folder"].clone())
                .collect::<Vec<_>>();
            let ready = installed && folders.iter().all(|row| row["valid"] == true);
            area = area.child(
                self.integration_actions(provider, None, json!(all), ready, cx)
                    .bg(rgb(TINT))
                    .rounded_md()
                    .p_2(),
            );
        }
        for (index, folder) in folders.iter().enumerate() {
            let custom = folder["custom"] == true;
            let valid = folder["valid"] == true;
            let mut label = wrap();
            if !custom {
                label = label.child(tag(tr("既定", "Default"), BLUE));
            }
            if !valid {
                label = label.child(tag(
                    tr("フォルダを確認してください", "Check this folder"),
                    RED,
                ));
            }
            label = label.child(
                small(s(folder, "folder").to_owned())
                    .text_size(px(13.))
                    .text_color(rgb(INK)),
            );
            let mut actions = self.integration_actions(
                provider,
                Some(index),
                json!([folder["folder"]]),
                installed && valid,
                cx,
            );
            if custom || folders.len() > 1 {
                let remove = if custom {
                    folder["folder"].clone()
                } else {
                    Value::Null
                };
                let text = if folders.len() == 1 {
                    tr("既定に戻す", "Use default")
                } else {
                    tr("一覧から外す", "Remove from list")
                };
                actions = actions.child(
                    btn(
                        format!("remove-{provider}-{index}"),
                        text,
                        cx,
                        move |app, _| {
                            app.submit(
                                "set_agent_folder",
                                json!({"provider":provider,"remove":remove}),
                            )
                        },
                    )
                    .disabled(busy || unknown),
                );
            }
            let mut row = col().gap_2().child(label);
            if let Some(notice) = self.setup.notice(provider, s(folder, "folder")) {
                row = row.child(hint(notice).text_color(rgb(AMBER)));
            }
            area = area.child(row.child(actions));
        }
        area
    }

    fn integration_actions(
        &self,
        provider: &'static str,
        row: Option<usize>,
        paths: Value,
        ready: bool,
        cx: &Context<Self>,
    ) -> Div {
        let params = json!({"provider":provider, "folders":paths});
        let action = |method: &'static str, label: &'static str| {
            let loading = self.worker.integrating(method, &params);
            let args = params.clone();
            btn(
                format!("{method}-{provider}-{row:?}"),
                label,
                cx,
                move |app, _| app.submit(method, args.clone()),
            )
            .loading(loading)
            .disabled(!ready || (self.worker.busy() && !loading))
        };
        let (setup, skill) = if row.is_none() {
            (
                tr(
                    "全フォルダに MCP とフックを登録",
                    "Register MCP and hooks in all folders",
                ),
                tr(
                    "全フォルダにスキルをインストール",
                    "Install skill in all folders",
                ),
            )
        } else {
            (
                tr("MCP とフックを登録", "Register MCP and hooks"),
                tr("スキルをインストール", "Install skill"),
            )
        };
        wrap()
            .child(action("setup", setup).icon(IconName::Plug))
            .child(action("install_skill", skill).primary())
    }

    fn choose_agent_folder(&self, provider: &'static str, cx: &mut Context<Self>) {
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: true,
            prompt: Some(tr("設定フォルダを追加", "Add configuration folders").into()),
        });
        cx.spawn(async move |this, cx| {
            let paths = prompt.await;
            let _ = this.update(cx, |app, cx| {
                if app.page != Page::Settings || app.settings_tab != SettingsTab::Agents {
                    return;
                }
                match paths {
                    Ok(Ok(Some(paths))) if !paths.is_empty() => {
                        if let Some(add) = paths
                            .iter()
                            .map(|path| path.to_str())
                            .collect::<Option<Vec<_>>>()
                        {
                            app.submit("set_agent_folder", json!({"provider":provider, "add":add}));
                        } else {
                            app.error = Some(
                                tr("フォルダ名を読み取れません。", "Unsupported folder name.")
                                    .into(),
                            );
                        }
                    }
                    Ok(Err(e)) => app.error = Some(e.to_string()),
                    _ => return,
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn emoji_picker(&self, prefs: &Preferences, cx: &Context<Self>) -> Div {
        let value = prefs.emoji.read(cx).value();
        let label = tr("PC の絵文字（任意）", "PC emoji (optional)");
        let presets = ["💻", "🖥️", "🍎", "🐱", "🐶", "🦊", "🚀", "🌙", ""];
        let buttons = presets.into_iter().enumerate().map(|(i, emoji)| {
            Toggle::new(("emoji", i))
                .label(if emoji.is_empty() {
                    tr("なし", "None")
                } else {
                    emoji
                })
                .checked(value.trim() == emoji)
                .on_click(cx.listener(move |app, checked, window, cx| {
                    app.prefs_mut().emoji.update(cx, |input, cx| {
                        input.set_value(if *checked { emoji } else { "" }, window, cx)
                    });
                    cx.notify();
                }))
        });
        col().gap_1()
            .child(small(label))
            .child(wrap()
                .child(div().w(px(84.)).child(Input::new(&prefs.emoji).aria_label(label)))
                .children(buttons))
            .child(hint(tr(
                "候補から選ぶか、絵文字を 1 つ貼り付けます。同期グループのほかの PC にも表示されます。",
                "Pick a preset or paste one emoji. It appears beside your PC name across the sync group.",
            )))
    }

    fn preferences_panel(&self, prefs: &Preferences, cx: &Context<Self>) -> Div {
        let languages = [
            (Language::Auto, "lang-auto", tr("自動判定", "Auto")),
            (Language::Japanese, "lang-ja", "日本語"),
            (Language::English, "lang-en", "English"),
        ];
        let controls = languages.map(|(language, id, label)| {
            Toggle::new(id)
                .label(label)
                .checked(prefs.language == language)
                .on_click(cx.listener(move |app, _, _, cx| {
                    app.prefs_mut().language = language;
                    // Reselecting Auto doesn't change the saved settings or trigger a snapshot.
                    if language == Language::Auto && app.data["settings"]["language"] == "auto" {
                        app.apply_language(language);
                    }
                    cx.notify();
                }))
        });
        let notify = Switch::new("waiting")
            .checked(prefs.notify)
            .accessibility_label(tr("入力待ちの通知", "Agent notifications"))
            .on_change(cx.listener(|app, checked, _, cx| {
                app.prefs_mut().notify = *checked;
                cx.notify();
            }));
        let pc = section(IconName::Monitor, tr("この PC の設定", "This PC"))
            .child(field(tr("表示名", "Display name"), &prefs.name))
            .child(self.emoji_picker(prefs, cx))
            .child(
                wrap()
                    .justify_between()
                    .child(tr("言語", "Language"))
                    .child(row().gap_1().children(controls)),
            )
            .child(
                row()
                    .justify_between()
                    .pt_3()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .child(tr(
                        "ほかの PC の AI が入力待ちになったら通知",
                        "Notify me when an agent on another PC needs input",
                    ))
                    .child(notify),
            );
        #[cfg(windows)]
        let pc = pc.children(prefs.startup.clone());
        let repos = section(IconName::FolderGit2, tr("ローカルのリポジトリ", "Local repositories"))
            .child(hint(tr(
                "AI を起動するフォルダを探すため、クローンが入っている親フォルダの絶対パスを指定します。",
                "Enter absolute paths to the folders that contain your clones. Peglane uses them to find where to start an agent.",
            )))
            .child(multiline(tr(
                "クローンの親フォルダ（1 行ずつ）", "Parent folders of local clones (one per line)",
            ), &prefs.roots));
        col().gap_4().child(pc).child(repos)
    }

    fn request_panel(&self, fields: &Fields, request: &Request, cx: &Context<Self>) -> Div {
        let mut form = panel()
            .gap_3()
            .child(field(tr("題名", "Title"), &request.title))
            .child(multiline(
                tr("本文（Markdown）", "Body (Markdown)"),
                &fields.note,
            ))
            .child(
                row()
                    .child(
                        field(
                            tr("リポジトリ（任意）", "Repository (optional)"),
                            &request.repo,
                        )
                        .flex_1(),
                    )
                    .child(
                        field(
                            tr("親カード（任意）", "Parent card (optional)"),
                            &request.parent,
                        )
                        .flex_1(),
                    ),
            )
            .child(small(tr("宛先", "Destination")))
            .child(fields.destination_controls(self, cx))
            .child(
                wrap()
                    .child(btn(
                        "attach-files",
                        tr("ファイルを添付", "Attach files"),
                        cx,
                        Self::attach_files,
                    ))
                    .child(small(tr(
                        "添付は暗号化せずに保存します。機密情報は含めないでください。",
                        "Attachments are stored unencrypted. Do not include secrets.",
                    ))),
            );
        for (index, file) in request.files.iter().enumerate() {
            form = form.child(
                row().child(small(file.clone()).flex_1().min_w_0()).child(
                    btn(
                        format!("remove-{index}"),
                        tr("外す", "Remove"),
                        cx,
                        move |app, _| {
                            if let Some(request) = app
                                .fields
                                .as_mut()
                                .and_then(|fields| fields.request.as_mut())
                                && index < request.files.len()
                            {
                                request.files.remove(index);
                            }
                        },
                    )
                    .ghost(),
                ),
            );
        }
        form.child(
            wrap()
                .child(
                    btn(
                        "send-request",
                        tr("依頼を送る", "Send request"),
                        cx,
                        Self::send_request,
                    )
                    .primary(),
                )
                .child(btn(
                    "discard",
                    tr("キャンセル", "Cancel"),
                    cx,
                    |app, _| app.navigate(Page::Board),
                )),
        )
    }

    fn send_request(&mut self, cx: &mut Context<Self>) {
        let fields = self.fields.as_ref().unwrap();
        let draft = fields.request.as_ref().unwrap();
        let title = draft.title.read(cx).value();
        if title.trim().is_empty() {
            self.error = Some(tr("題名を入力してください。", "Enter a title.").into());
            return;
        }
        let mut args = json!({"title":title.trim(),"body":fields.note(cx),"to":fields.destination(cx),"attach":draft.files});
        for (key, input) in [("repo", &draft.repo), ("parent", &draft.parent)] {
            let value = input.read(cx).value();
            if !value.trim().is_empty() {
                args[key] = json!(value.trim());
            }
        }
        self.submit("request_create", args);
    }

    fn attach_files(&mut self, cx: &mut Context<Self>) {
        let draft = self.fields.as_ref().unwrap().note.clone();
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some(tr("添付", "Attach").into()),
        });
        cx.spawn(async move |this, cx| {
            let paths = prompt.await;
            let _ = this.update(cx, |app, cx| {
                // A second draft may already be open when the native picker returns.
                let Some(fields) = &mut app.fields else {
                    return;
                };
                if fields.note != draft {
                    return;
                }
                let Some(request) = &mut fields.request else {
                    return;
                };
                match paths {
                    Ok(Ok(Some(paths))) => {
                        for path in paths {
                            if let Some(path) = path.to_str() {
                                if !request.files.iter().any(|file| file == path) {
                                    request.files.push(path.to_owned());
                                }
                            } else {
                                app.error = Some(
                                    tr("ファイル名を読み取れません。", "Unsupported file name.")
                                        .into(),
                                );
                            }
                        }
                    }
                    Ok(Err(e)) => app.error = Some(e.to_string()),
                    _ => return,
                }
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn assigning_or_attaching_does_not_submit_the_draft() {
        for method in ["assign", "attachment_add"] {
            let params = json!({"card":"a","to":{},"path":"example.txt"});
            assert!(SubmittedNote::capture(method, &params, 1).is_none());
        }
    }

    #[test]
    fn only_a_successful_reply_for_the_same_note_clears_it() {
        for method in ["comment", "task_handoff"] {
            let params = json!({"card":"a","note":"確認を依頼"});
            let note = SubmittedNote::capture(method, &params, 1).unwrap();
            assert!(note.matches(method, true, "a", 1, "確認を依頼"));
            assert!(!note.matches(method, false, "a", 1, "確認を依頼"));
            assert!(!note.matches("assign", true, "a", 1, "確認を依頼"));
            assert!(!note.matches("attachment_add", true, "a", 1, "確認を依頼"));
            assert!(!note.matches(method, true, "a", 1, "確認を依頼\n追記"));

            // A different card, a new request, or reopening the same card.
            assert!(!note.matches(method, true, "b", 1, "確認を依頼"));
            assert!(!note.matches(method, true, "", 2, "確認を依頼"));
            assert!(!note.matches(method, true, "a", 2, "確認を依頼"));
        }
    }

    #[test]
    fn lists_preserve_paths_with_spaces_across_platforms() {
        assert_eq!(
            lines("  C:\\My Projects  \r\n\r\n /Users/me/開発 \n"),
            ["C:\\My Projects", "/Users/me/開発"]
        );
    }
}
