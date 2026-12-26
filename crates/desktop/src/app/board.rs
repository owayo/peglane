use super::*;

const COLUMNS: [(&str, IconName, u32); 4] = [
    ("todo", IconName::CircleDashed, SUB),
    ("doing", IconName::CircleDot, BLUE),
    ("review", IconName::Hourglass, AMBER),
    ("done", IconName::CircleCheck, TEAL),
];

#[derive(Clone)]
struct Drag {
    id: String,
    release: Option<(&'static str, Value)>,
}

impl Drag {
    fn new(card: &Value) -> Self {
        Self {
            id: s(card, "id").to_owned(),
            release: detail::release_confirmation(card),
        }
    }
}

#[test]
fn detail_and_drag_keep_the_original_release_target() {
    let mut card = json!({"id":"R1","holder":{"session":"later"},"generation":1,
        "stamp":{"millis":2,"counter":0,"node":"two"}});
    let drag = Drag::new(&card);
    let detail = detail::release_confirmation(&card);
    let expected = json!({"card":"R1","generation":1,"stamp":card["stamp"]});
    card["stamp"]["node"] = json!("one");
    assert_eq!(detail, Some(("force_release", expected)));
    assert_eq!(drag.release, detail);
    assert_ne!(detail, detail::release_confirmation(&card));
    card["holder"] = Value::Null;
    assert!(Drag::new(&card).release.is_none());
}

impl Render for Drag {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        panel().text_color(rgb(BLUE)).child(self.id.clone())
    }
}

fn label(card: &Value) -> String {
    if let Some(number) = card["number"].as_u64() {
        format!(
            "{}#{number}",
            s(card, "repo").rsplit('/').next().unwrap_or("")
        )
    } else {
        s(card, "id").chars().take(8).collect()
    }
}

pub(super) fn badges(card: &Value) -> Div {
    let mut flags = wrap().gap_1();
    for (condition, name, color) in [
        (card["conflict"] == true, "conflict", RED),
        (pending(card), "pending", AMBER),
        (card["handoff"].is_object(), "handoff", BLUE),
    ] {
        if condition {
            flags = flags.child(tag(t!(name).into_owned(), color));
        }
    }
    flags
}

impl Screen {
    pub(super) fn next_step(&self, card: &Value, action: &str) -> Div {
        let approval = matches!(action, "approve_request" | "approve_handoff");
        let (color, background) = match action {
            "approve_request" | "approve_handoff" => (AMBER, 0xfff3da),
            "conflict" => (RED, 0xffeae7),
            _ => (BLUE, TINT),
        };
        let heading = format!("action.{action}");
        let guide = format!("guide.{action}");
        let mut note = col().p_2().rounded_md().gap_1().bg(rgb(background)).child(
            small(t!(&heading).into_owned())
                .text_size(px(13.))
                .text_color(rgb(color))
                .font_weight(FontWeight::SEMIBOLD),
        );
        if approval {
            let (sender, to) = if action == "approve_handoff" {
                (&card["holder"], &card["handoff"]["to"])
            } else {
                (&card["creator"], &card["to"])
            };
            let sender = person(sender, &self.data);
            let mut recipient = address(to, &self.data);
            if recipient.is_empty() {
                recipient = t!("all").into_owned();
            }
            let route = if sender.is_empty() {
                format!("{} · {recipient}", t!("destination"))
            } else {
                format!("{sender} → {recipient}")
            };
            note = note.child(small(route));
        }
        note.child(
            small(t!(&guide).into_owned())
                .line_height(px(18.))
                .text_color(rgb(INK)),
        )
    }

    pub(super) fn board(&self, cards: Vec<&Value>, cx: &Context<Self>) -> impl IntoElement {
        let mut board = col()
            .id("board-scroll")
            .overflow_scroll()
            .flex_1()
            .min_h_0()
            .p_4()
            .gap_4();
        if cards.is_empty() {
            let (icon, heading, hint) = if self.filters.active() {
                (IconName::SearchX, "no_matches", "no_matches_hint")
            } else if self.page == Page::Inbox {
                (IconName::Inbox, "empty_inbox", "empty_inbox_hint")
            } else if self.data["github"]["login"].is_null() {
                (IconName::Kanban, "empty_board", "connect_hint")
            } else {
                (IconName::Kanban, "empty_board", "empty_board_hint")
            };
            return board.child(
                col()
                    .items_center()
                    .pt_12()
                    .px_3()
                    .child(div().text_size(px(32.)).text_color(rgb(BLUE)).child(icon))
                    .child(title(t!(heading).into_owned()))
                    .child(small(t!(hint).into_owned()).text_center())
                    .when(self.filters.active(), |el| {
                        el.child(self.clear_filters_button("reset", cx).primary())
                    }),
            );
        }
        let mut groups = BTreeMap::<String, Vec<&Value>>::new();
        let mut names = BTreeMap::<String, String>::new();
        let settings = &self.data["settings"];
        if self.group == Group::Pc {
            for node in std::iter::once(settings).chain(list(&self.data, "peers")) {
                let id = s(node, "node_id").to_owned();
                if id.is_empty() {
                    continue;
                }
                names.insert(id.clone(), device_label(node));
                groups.entry(id).or_default();
            }
        }
        for card in cards {
            let key = match self.group {
                Group::Flat => "",
                Group::Pc => {
                    let holder = &card["holder"];
                    if let Some(id) = holder["node_id"].as_str() {
                        names
                            .entry(id.to_owned())
                            .or_insert_with(|| s(holder, "node").to_owned());
                        id
                    } else {
                        match s(card_destination(card), "node") {
                            "any" => "",
                            id => id,
                        }
                    }
                }
                Group::Repo => s(card, "repo"),
            };
            groups.entry(key.to_owned()).or_default().push(card);
        }
        let mut groups = groups.into_iter().collect::<Vec<_>>();
        if self.group == Group::Pc {
            // Keep empty PCs as drop targets, but don't let them bury search results.
            groups.sort_by_key(|(id, cards)| {
                (
                    cards.is_empty(),
                    id != s(settings, "node_id"),
                    id.is_empty(),
                    names.get(id),
                )
            });
        }
        for (index, (group, cards)) in groups.into_iter().enumerate() {
            let caption = if group.is_empty() {
                t!("unassigned").into_owned()
            } else {
                names.get(&group).unwrap_or(&group).clone()
            };
            let collapsed = self.group != Group::Flat && self.collapsed.contains(&group);
            let mut lane = col()
                .flex_none()
                .min_w(px(if self.filters.show_done { 816. } else { 600. }))
                .w_full()
                .id(("lane", index));
            if self.group != Group::Flat {
                let key = group.clone();
                let heading = row()
                    .id(("group", index))
                    .h(px(36.))
                    .px_2()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|el| el.bg(rgb(TINT)))
                    .child(if collapsed {
                        IconName::ChevronRight
                    } else {
                        IconName::ChevronDown
                    })
                    .child(if self.group == Group::Pc {
                        IconName::Monitor
                    } else {
                        IconName::FolderGit2
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(16.))
                            .child(caption),
                    )
                    .child(tag(cards.len().to_string(), BLUE))
                    .when(
                        self.group == Group::Pc
                            && !group.is_empty()
                            && group == s(settings, "node_id"),
                        |el| el.child(small(t!("current").into_owned())),
                    )
                    .on_click(cx.listener(move |app, _, _, cx| {
                        if !app.collapsed.remove(&key) {
                            app.collapsed.insert(key.clone());
                        }
                        cx.notify();
                    }));
                lane = lane.child(heading);
            }
            if self.group == Group::Pc && !group.is_empty() {
                lane = lane
                    .drag_over::<Drag>(|style, _, _, _| style.bg(rgb(TINT)))
                    .on_drop(cx.listener(move |app, drag: &Drag, _, cx| {
                        app.submit("assign", json!({"card":drag.id,"to":{"node":group}}));
                        cx.notify();
                    }));
            }
            if collapsed {
                board = board.child(lane);
                continue;
            }
            if self.page == Page::Inbox {
                // A request and an interrupted task can share a board column but
                // need very different actions. Put approvals first in each group.
                let mut items = cards;
                items.sort_by_key(|card| match event(card, settings) {
                    Some("pending") => 0,
                    Some("conflict") => 1,
                    Some(_) => 2,
                    None => 3,
                });
                board = board.child(
                    lane.gap_2()
                        .children(items.into_iter().map(|card| self.tile(card, cx))),
                );
                continue;
            }
            let has_issues = cards.iter().any(|card| card["kind"] == "issue");
            let mut columns = div().flex().gap_3().w_full();
            for (state, icon, color) in COLUMNS {
                if state == "done" && !self.filters.show_done {
                    continue;
                }
                let items: Vec<_> = cards
                    .iter()
                    .filter(|card| card["status"] == state)
                    .collect();
                let heading = row()
                    .child(div().text_size(px(17.)).text_color(rgb(color)).child(icon))
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(t!(state).into_owned()),
                    )
                    .child(
                        small(items.len().to_string())
                            .font_weight(FontWeight::SEMIBOLD)
                            .rounded_full()
                            .px_2()
                            .bg(rgb(WHITE)),
                    );
                let mut column = col()
                    .id((state, index))
                    .flex_1()
                    .min_w_0()
                    .min_h(px(120.))
                    .rounded_lg()
                    .bg(rgb(0xe9eef6))
                    .gap(px(10.))
                    .p_2()
                    .child(
                        col()
                            .gap_0()
                            .px_1()
                            .py_1()
                            .child(heading)
                            .when(has_issues, |el| {
                                let key = format!("issue_hint.{state}");
                                el.child(small(t!(&key).into_owned()).line_height(px(18.)))
                            }),
                    );
                if state == "todo" {
                    column = column
                        .drag_over::<Drag>(|style, drag, _, _| {
                            if drag.release.is_some() {
                                style.bg(rgb(TINT))
                            } else {
                                style
                            }
                        })
                        .can_drop(|drag, _, _| {
                            drag.downcast_ref::<Drag>()
                                .is_some_and(|d| d.release.is_some())
                        })
                        .on_drop(cx.listener(|app, drag: &Drag, _, cx| {
                            app.select(&drag.id);
                            app.confirm = drag.release.clone();
                            cx.notify();
                        }));
                }
                if items.is_empty() {
                    column = column.child(small(t!("empty").into_owned()).p_3().text_center());
                } else {
                    column = column.children(items.into_iter().map(|card| self.tile(card, cx)));
                }
                columns = columns.child(column);
            }
            board = board.child(lane.child(columns));
        }
        board
    }

    fn tile(&self, card: &Value, cx: &Context<Self>) -> impl IntoElement {
        let drag = Drag::new(card);
        let id = drag.id.clone();
        let to = address(card_destination(card), &self.data);
        let holder = &card["holder"];
        let kind = s(card, "kind");
        let header = row()
            .child(tag(
                t!(kind).into_owned(),
                match kind {
                    "request" => VIOLET,
                    "pr" => TEAL,
                    _ => BLUE,
                },
            ))
            .child(small(label(card)).flex_1().min_w_0().truncate())
            .when_some(card["pr"].as_u64(), |el, pr| {
                el.child(
                    row()
                        .gap_1()
                        .text_size(px(12.))
                        .text_color(rgb(TEAL))
                        .child(IconName::GitPullRequest)
                        .child(format!("#{pr}")),
                )
            });
        let mut tile = panel().w_full().shadow_xs().child(header).child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_size(px(15.))
                .line_height(px(22.))
                .line_clamp(2)
                .child(s(card, "title").to_owned()),
        );
        if self.page == Page::Inbox
            && let Some(action) = inbox_action(card, &self.data["settings"])
        {
            tile = tile.child(self.next_step(card, action));
        }
        if !to.is_empty() && (self.page != Page::Inbox || !pending(card)) {
            tile = tile.child(
                row()
                    .gap_1()
                    .text_size(px(13.))
                    .text_color(rgb(SUB))
                    .child(IconName::ArrowRight)
                    .child(div().min_w_0().truncate().child(to)),
            );
        }
        if holder.is_object() {
            let state = s(holder, "state");
            tile = tile.child(
                wrap()
                    .gap_1()
                    .child(
                        row()
                            .gap_1()
                            .text_size(px(13.))
                            .min_w_0()
                            .text_color(rgb(SUB))
                            .child(IconName::Monitor)
                            .child(div().min_w_0().truncate().child(person(holder, &self.data))),
                    )
                    .child(tag(
                        t!(state).into_owned(),
                        match state {
                            "interrupted" => RED,
                            "offline" | "waiting" => AMBER,
                            _ => TEAL,
                        },
                    )),
            );
        }
        if self.page != Page::Inbox
            && (card["handoff"].is_object() || card["conflict"] == true || pending(card))
        {
            tile = tile.child(badges(card));
        }
        let mut footer = row().text_size(px(12.)).text_color(rgb(SUB));
        if self.page == Page::Inbox {
            footer = footer.child(
                row()
                    .gap_1()
                    .text_color(rgb(BLUE))
                    .child(t!("open_details").into_owned())
                    .child(IconName::ChevronRight),
            );
        }
        for (field, icon) in [
            ("thread", IconName::MessageSquare),
            ("attachments", IconName::Paperclip),
        ] {
            let count = list(card, field).len();
            if count > 0 {
                footer = footer.child(row().gap_1().child(icon).child(count.to_string()));
            }
        }
        tile.child(
            footer
                .child(div().flex_1())
                .child(age(s(card, "updated_at"))),
        )
        .id(SharedString::from(format!("card-{id}")))
        .cursor_pointer()
        .when(id == self.selected, |el| {
            el.border_color(rgb(BLUE)).bg(rgb(0xfafdff))
        })
        .hover(|el| el.border_color(rgb(BLUE)))
        .on_click(cx.listener(move |app, _, _, cx| {
            app.select(&id);
            app.submit("task_get", json!({"card":id}));
            cx.notify();
        }))
        .on_drag(drag, |item, _, _, cx| cx.new(|_| item.clone()))
    }

    pub(super) fn agents(&self) -> impl IntoElement {
        let mut view = col()
            .id("agents-view")
            .overflow_y_scroll()
            .flex_1()
            .min_h_0()
            .p_4()
            .gap_3();
        let mut groups = BTreeMap::<String, Vec<&Value>>::new();
        let mut busy = BTreeMap::<(&str, &str), usize>::new();
        for agent in list(&self.data, "sessions") {
            groups
                .entry(holder_label(agent, &self.data))
                .or_default()
                .push(agent);
        }
        let cards = list(&self.data, "cards");
        let mut sessions = BTreeSet::new();
        for card in cards {
            let holder = &card["holder"];
            let cwd = s(holder, "cwd");
            if !cwd.is_empty()
                && sessions.insert((
                    s(holder, "node_id"),
                    s(holder, "session"),
                    s(holder, "provider"),
                ))
            {
                *busy.entry((s(holder, "node_id"), cwd)).or_default() += 1;
            }
        }
        if groups.is_empty() {
            view = view.child(panel().child(t!("no_sessions").into_owned()));
        }
        let waiting = |agent: &Value| waiting_elsewhere(agent, &self.data["settings"]);
        let mut groups: Vec<_> = groups.into_iter().collect();
        groups.sort_by_key(|(_, agents)| !agents.iter().any(|agent| waiting(agent)));
        for (node, mut agents) in groups {
            view = view.child(title(node));
            agents.sort_by_key(|agent| !waiting(agent));
            for agent in agents {
                let cwd = s(agent, "cwd");
                let mut item = panel()
                    .when(waiting(agent), |el| {
                        el.border_color(rgb(AMBER))
                            .child(small(t!("guide.waiting").into_owned()).text_color(rgb(AMBER)))
                    })
                    .child(
                        wrap()
                            .child(title(person(agent, &self.data)))
                            .child(tag(t!(s(agent, "state")).into_owned(), TEAL)),
                    )
                    .child(small(format!(
                        "{}  {}",
                        s(agent, "display_name"),
                        s(agent, "session")
                    )))
                    .child(small(format!("{cwd}  {}", s(agent, "branch"))));
                if busy
                    .get(&(s(agent, "node_id"), cwd))
                    .is_some_and(|&n| n > 1)
                {
                    item = item.child(tag(t!("same_dir").into_owned(), RED));
                }
                for card in cards.iter().filter(|c| {
                    c["holder"]["node_id"] == agent["node_id"]
                        && c["holder"]["provider"] == agent["provider"]
                        && c["holder"]["session"] == agent["session"]
                }) {
                    item = item.child(small(format!("{}  {}", label(card), s(card, "title"))));
                }
                view = view.child(item);
            }
        }
        view
    }
}
