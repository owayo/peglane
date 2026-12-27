use super::*;
use gpui_component::{Size, button::Toggle};
use std::sync::{Arc, LazyLock};

const NAV: u32 = 0x15243a;
const NAV_MUTED: u32 = 0xa7bad4;
const NAV_HOVER: u32 = 0x233b59;
const NAV_ACTIVE: u32 = 0x284f82;

fn mark() -> impl IntoElement {
    static ICON: LazyLock<Arc<gpui::Image>> = LazyLock::new(|| {
        Arc::new(gpui::Image::from_bytes(
            gpui::ImageFormat::Png,
            include_bytes!("../../assets/peglane-transparent.png").to_vec(),
        ))
    });
    gpui::img(ICON.clone()).size(px(34.)).flex_none()
}

impl Screen {
    pub(super) fn ensure_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.search.is_some() {
            return;
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("search").into_owned())
                .default_value(self.filters.query.clone())
                .clean_on_escape()
        });
        cx.subscribe(&input, |app, input, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                app.filters.query = input.read(cx).value().to_string();
                app.collapsed.clear();
                cx.notify();
            }
        })
        .detach();
        self.search = Some(input);
    }

    pub(super) fn clear_filters_button(&self, id: &'static str, cx: &Context<Self>) -> Button {
        Button::new(id)
            .small()
            .label(t!("clear_filters").into_owned())
            .on_click(cx.listener(|app, _, window, cx| {
                app.filters.values.clear();
                app.filters.query.clear();
                app.collapsed.clear();
                if let Some(input) = &app.search {
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                }
                cx.notify();
            }))
    }

    pub(super) fn header(&self, results: Option<&CardResults>, cx: &Context<Self>) -> Div {
        let mut heading = row()
            .flex_none()
            .child(title(t!(self.page.title()).into_owned()).text_size(px(20.)));
        if let Some(results) = results {
            let n = results.cards.len();
            let count = if self.filters.active() {
                format!("{n} / {}", results.total)
            } else {
                n.to_string()
            };
            heading = heading.child(tag(count, BLUE));
        }
        let mut actions = wrap();
        if self.worker.busy() {
            actions = actions.child(small(t!("busy").into_owned()));
        } else if let Some((key, _)) = self.flash {
            actions = actions.child(small(t!(key).into_owned()).text_color(rgb(TEAL)));
        }
        if self.page == Page::Board && self.data["github"]["login"].is_null() {
            actions = actions.child(
                btn(
                    "connect-github",
                    t!("connect_github").into_owned(),
                    cx,
                    |app, _| {
                        app.settings_tab = forms::SettingsTab::Github;
                        app.navigate(Page::Settings);
                    },
                )
                .icon(IconName::Link)
                .with_size(Size::Medium)
                .tooltip(t!("connect_hint").into_owned()),
            );
        } else if self.page == Page::Board {
            actions = actions.child(
                call("refresh", "refresh", json!({}), cx)
                    .icon(IconName::RefreshCw)
                    .with_size(Size::Medium)
                    .tooltip(format!(
                        "@{} · {}",
                        s(&self.data["github"], "login"),
                        t!("refresh_hint")
                    ))
                    .disabled(self.worker.busy()),
            );
        }
        if self.page == Page::Settings {
            actions = actions.child(self.settings_actions(cx));
        } else if self.page != Page::New {
            actions = actions.child(
                btn("add", t!("new").into_owned(), cx, |app, _| {
                    app.navigate(Page::New)
                })
                .icon(IconName::Plus)
                .with_size(Size::Medium)
                .primary(),
            );
        }
        let show_closures = self.page == Page::Board && !self.closures.groups.is_empty();
        let mut header = col()
            .gap_0()
            .flex_none()
            .bg(rgb(WHITE))
            .border_b_1()
            .border_color(rgb(LINE))
            .child(
                wrap()
                    .min_h(px(64.))
                    .px_4()
                    .py_2()
                    .justify_between()
                    .child(heading.when(show_closures, |el| el.min_w(gpui::relative(0.2))))
                    .when(show_closures, |el| el.child(self.recent_closures(cx)))
                    .child(actions),
            );
        if let Some(results) = results {
            header = header.child(self.toolbar(results, cx));
            if self.page == Page::Board
                && let Some(report) = &self.refreshed
            {
                header = header.child(self.issue_summary(report, &results.cards, cx));
            }
        }
        header
    }

    fn toolbar(&self, results: &CardResults, cx: &Context<Self>) -> Div {
        let input = self.search.as_ref().unwrap();
        let search = Input::new(input)
            .aria_label(t!("search").into_owned())
            .prefix(div().text_color(rgb(SUB)).child(IconName::Search))
            .cleanable(true)
            .when(self.filters.query.is_empty(), |search| {
                search.suffix(
                    small(if cfg!(target_os = "macos") {
                        "⌘ F"
                    } else {
                        "Ctrl F"
                    })
                    .bg(rgb(BG))
                    .rounded_sm()
                    .px_1(),
                )
            });
        let groups = row().gap_1().p(px(3.)).bg(rgb(BG)).rounded_lg().children(
            [
                (Group::Flat, "flat", IconName::Kanban),
                (Group::Pc, "by_pc", IconName::Monitor),
                (Group::Repo, "by_repo", IconName::FolderGit2),
            ]
            .map(|(group, key, icon)| {
                Toggle::new(key)
                    .icon(icon)
                    .label(t!(key).into_owned())
                    .gap_1()
                    .text_size(px(13.))
                    .h(px(28.))
                    .checked(self.group == group)
                    .when(self.group == group, |el| {
                        el.bg(rgb(WHITE))
                            .text_color(rgb(BLUE))
                            .font_weight(FontWeight::SEMIBOLD)
                            .shadow_sm()
                    })
                    .on_click(cx.listener(move |app, _, _, cx| {
                        if app.group != group {
                            app.group = group;
                            app.collapsed.clear();
                            cx.notify();
                        }
                    }))
            }),
        );
        let show_done = Switch::new("show-done")
            .small()
            .checked(self.filters.show_done)
            .label(t!("show_done").into_owned())
            .on_change(cx.listener(|app, checked, _, cx| {
                app.filters.show_done = *checked;
                app.close_hidden_card();
                app.collapsed.clear();
                cx.notify();
            }));
        let mut toolbar = col().px_4().pb_3().child(
            wrap()
                .gap_3()
                .justify_between()
                .child(div().flex_1().min_w(px(212.)).max_w(px(380.)).child(search))
                .child(wrap().gap_3().child(groups).child(show_done)),
        );
        if !self.filters.values.is_empty() {
            let mut chips = wrap().gap_1();
            for (&key, value) in &self.filters.values {
                let label = format!("{} · {}", t!(key), results.label(key, value));
                chips = chips.child(
                    row()
                        .id(key)
                        .gap_1()
                        .py_1()
                        .px_2()
                        .max_w(px(228.))
                        .rounded_md()
                        .bg(rgb(TINT))
                        .text_color(rgb(BLUE))
                        .text_size(px(12.))
                        .cursor_pointer()
                        .hover(|s| s.bg(rgb(0xd9e8ff)))
                        .child(div().min_w_0().truncate().child(label))
                        .child(IconName::X)
                        .on_click(cx.listener(move |app, _, _, cx| {
                            app.filters.values.remove(key);
                            app.collapsed.clear();
                            cx.notify();
                        })),
                );
            }
            toolbar = toolbar.child(chips.child(self.clear_filters_button("clear-all", cx).link()));
        }
        toolbar
    }

    fn issue_summary(&self, report: &IssueRefresh, visible: &[&Value], cx: &Context<Self>) -> Div {
        let hidden = if self.filters.active() {
            report.hidden(&self.data, visible)
        } else {
            0
        };
        let message = if report.ids.is_empty() {
            t!("refresh_empty", login = &report.login).into_owned()
        } else {
            t!(
                "refresh_result",
                login = &report.login,
                n = report.ids.len()
            )
            .into_owned()
        };
        wrap()
            .bg(rgb(TINT))
            .px_4()
            .py_1()
            .child(small(message).text_color(rgb(INK)))
            .when(report.closed > 0, |el| {
                el.child(
                    small(t!("refresh_closed", n = report.closed).into_owned())
                        .text_color(rgb(INK)),
                )
            })
            .when(report.unchecked > 0, |el| {
                el.child(
                    small(t!("refresh_unchecked", n = report.unchecked).into_owned())
                        .text_color(rgb(INK)),
                )
            })
            .when(hidden > 0, |el| {
                el.child(small(t!("refresh_hidden", n = hidden).into_owned()))
                    .child(self.clear_filters_button("show-issues", cx).link())
            })
            .child(div().flex_1())
            .child(
                btn("dismiss-refresh", t!("close").into_owned(), cx, |app, _| {
                    app.refreshed = None;
                })
                .ghost(),
            )
    }

    pub(super) fn sidebar(&self, results: Option<&CardResults>, cx: &Context<Self>) -> Div {
        let mut nav = col()
            .gap_1()
            .w(px(208.))
            .h_full()
            .flex_none()
            .bg(rgb(NAV))
            .text_color(rgb(WHITE))
            .p_3()
            .child(
                row()
                    .h(px(44.))
                    .mb_2()
                    .gap_3()
                    .child(mark())
                    .child(title("Peglane").text_size(px(19.))),
            );
        for (page, icon) in [
            (Page::Board, IconName::Kanban),
            (Page::Inbox, IconName::Inbox),
            (Page::Agents, IconName::Bot),
            (Page::Settings, IconName::Settings),
        ] {
            let count = match page {
                Page::Inbox => self.card_index.inbox_count(self.filters.show_done),
                Page::Agents => list(&self.data, "sessions").len(),
                _ => 0,
            };
            nav = nav.child(
                row()
                    .id(page.title())
                    .h(px(38.))
                    .px_3()
                    .gap_3()
                    .rounded_md()
                    .cursor_pointer()
                    .text_color(rgb(0xd5e1ef))
                    .when(self.page == page, |el| {
                        el.bg(rgb(NAV_ACTIVE))
                            .text_color(rgb(WHITE))
                            .font_weight(FontWeight::SEMIBOLD)
                    })
                    .when(self.page != page, |el| el.hover(|el| el.bg(rgb(NAV_HOVER))))
                    .child(div().text_size(px(17.)).child(icon))
                    .child(t!(page.title()).into_owned())
                    .child(div().flex_1())
                    .when(count > 0, |el| {
                        el.child(
                            small(count.to_string())
                                .text_color(rgb(WHITE))
                                .px(px(7.))
                                .rounded_full()
                                .bg(rgb(0x385575)),
                        )
                    })
                    .on_click(cx.listener(move |app, _, _, cx| {
                        app.navigate(page);
                        cx.notify();
                    })),
            );
        }
        let mut options = col().flex_none().w_full().gap_2();
        if let Some(results) = results
            && !results.options.is_empty()
        {
            nav = nav.child(
                row()
                    .mt_3()
                    .pt_3()
                    .pb_1()
                    .px_2()
                    .border_t_1()
                    .border_color(rgb(0x32465f))
                    .text_color(rgb(0xe3ecfa))
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(IconName::ListFilter)
                    .child(t!("filters").into_owned()),
            );
            for field in FILTER_FIELDS {
                let Some(values) = results.options.get(field) else {
                    continue;
                };
                let mut section = col().gap_0().child(
                    small(t!(field).into_owned())
                        .text_color(rgb(NAV_MUTED))
                        .px_2()
                        .py_1(),
                );
                for (i, (value, n)) in values.iter().enumerate() {
                    let active = self.filters.values.get(field) == Some(value);
                    let value = value.clone();
                    section = section.child(
                        row()
                            .id((field, i))
                            .h(px(30.))
                            .px_2()
                            .text_size(px(13.))
                            .rounded_md()
                            .when(active, |el| el.bg(rgb(NAV_ACTIVE)))
                            .when(!active, |el| el.hover(|el| el.bg(rgb(NAV_HOVER))))
                            .cursor_pointer()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .child(results.label(field, &value)),
                            )
                            .when(active, |el| el.child(IconName::Check))
                            .when(!active, |el| {
                                el.child(small(n.to_string()).text_color(rgb(NAV_MUTED)))
                            })
                            .on_click(cx.listener(move |app, _, _, cx| {
                                if active {
                                    app.filters.values.remove(field);
                                } else {
                                    app.filters.values.insert(field, value.clone());
                                }
                                app.collapsed.clear();
                                cx.notify();
                            })),
                    );
                }
                options = options.child(section);
            }
        }
        let paused = self.data["paused"] == true;
        let online = list(&self.data, "peers")
            .iter()
            .filter(|p| p["online"] == true)
            .count();
        nav.child(
            col()
                .id("options")
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .child(options),
        )
        .child(
            row()
                .pt_3()
                .px_1()
                .gap_3()
                .border_t_1()
                .border_color(rgb(0x32465f))
                .child(div().text_size(px(17.)).child(IconName::Monitor))
                .child(
                    col()
                        .flex_1()
                        .min_w_0()
                        .gap_0()
                        .child(
                            div()
                                .text_size(px(13.))
                                .font_weight(FontWeight::SEMIBOLD)
                                .truncate()
                                .child(device_label(&self.data["settings"])),
                        )
                        .child(
                            small(if paused {
                                t!("paused").into_owned()
                            } else {
                                t!("peers", n = online).into_owned()
                            })
                            .text_color(rgb(if paused {
                                0xffcc80
                            } else {
                                0x8ae0d4
                            })),
                        ),
                )
                .child(
                    Button::new("toggle")
                        .small()
                        .icon(if paused {
                            IconName::Play
                        } else {
                            IconName::Pause
                        })
                        .accessibility_label(
                            t!(if paused { "resume" } else { "pause" }).into_owned(),
                        )
                        .tooltip(t!(if paused { "resume" } else { "pause" }).into_owned())
                        .on_click(cx.listener(|app, _, _, cx| {
                            app.toggle();
                            cx.notify();
                        })),
                ),
        )
    }
}
