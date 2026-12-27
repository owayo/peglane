use super::*;
use std::{cell::RefCell, ops::Range};

const COLUMNS: [(&str, IconName, u32); 4] = [
    ("todo", IconName::CircleDashed, SUB),
    ("doing", IconName::CircleDot, BLUE),
    ("review", IconName::Hourglass, AMBER),
    ("done", IconName::CircleCheck, TEAL),
];

pub(super) struct BoardState {
    list: gpui::ListState,
    rows: RefCell<Option<Rc<BoardRows>>>,
}

impl Default for BoardState {
    fn default() -> Self {
        Self {
            list: gpui::ListState::new(0, gpui::ListAlignment::Top, px(160.)),
            rows: RefCell::default(),
        }
    }
}

struct BoardRows {
    group: Group,
    inbox: bool,
    show_done: bool,
    collapsed: BTreeSet<String>,
    indices: Vec<usize>,
    lanes: Vec<Lane>,
}

struct Lane {
    key: String,
    caption: String,
    count: usize,
    collapsed: bool,
    has_issues: bool,
    columns: [Vec<usize>; COLUMNS.len()],
    range: Range<usize>,
}

impl Lane {
    fn render_tiles<T>(
        &self,
        offset: usize,
        mut render: impl FnMut(usize) -> T,
    ) -> [Option<T>; COLUMNS.len()] {
        self.columns
            .each_ref()
            .map(|items| items.get(offset).copied().map(&mut render))
    }
}

impl BoardState {
    pub(super) fn invalidate(&mut self) {
        *self.rows.get_mut() = None;
    }

    fn rows(
        &self,
        data: &Value,
        cards: Vec<&Value>,
        group: Group,
        inbox: bool,
        show_done: bool,
        collapsed: &BTreeSet<String>,
    ) -> Rc<BoardRows> {
        let all = list(data, "cards");
        if let Some(rows) = self.rows.borrow().as_ref()
            && rows.group == group
            && rows.inbox == inbox
            && rows.show_done == show_done
            && rows.collapsed == *collapsed
            && rows.indices.len() == cards.len()
            && rows
                .indices
                .iter()
                .zip(&cards)
                .all(|(&i, &card)| std::ptr::eq(&all[i], card))
        {
            return rows.clone();
        }

        // Filters preserve snapshot order. Walk the snapshot once to turn its
        // borrowed cards into indices for the deferred GPUI row callback.
        let mut source = all.iter().enumerate();
        let indices = cards
            .into_iter()
            .map(|card| {
                source
                    .find(|(_, candidate)| std::ptr::eq(*candidate, card))
                    .expect("filtered cards are a subsequence of the snapshot")
                    .0
            })
            .collect();
        let mut rows = BoardRows {
            group,
            inbox,
            show_done,
            collapsed: collapsed.clone(),
            indices,
            lanes: Vec::new(),
        };
        let count = rows.group_cards(data);
        let top = self.list.logical_scroll_top();
        self.list.reset(count);
        self.list.scroll_to(top);
        let rows = Rc::new(rows);
        self.rows.replace(Some(rows.clone()));
        rows
    }
}

impl BoardRows {
    fn group_cards(&mut self, data: &Value) -> usize {
        let all = list(data, "cards");
        let mut groups = BTreeMap::<String, Vec<usize>>::new();
        let mut names = BTreeMap::<String, String>::new();
        let settings = &data["settings"];
        if self.group == Group::Pc {
            for node in std::iter::once(settings).chain(list(data, "peers")) {
                let id = s(node, "node_id").to_owned();
                if id.is_empty() {
                    continue;
                }
                names.insert(id.clone(), device_label(node));
                groups.entry(id).or_default();
            }
        }
        for &index in &self.indices {
            let card = &all[index];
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
            groups.entry(key.to_owned()).or_default().push(index);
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
        let mut start = 0;
        for (group, mut cards) in groups {
            let caption = if group.is_empty() {
                t!("unassigned").into_owned()
            } else {
                names.get(&group).unwrap_or(&group).clone()
            };
            let collapsed = self.group != Group::Flat && self.collapsed.contains(&group);
            let count = cards.len();
            let mut columns: [Vec<usize>; COLUMNS.len()] = Default::default();
            let mut has_issues = false;
            if !collapsed {
                if self.inbox {
                    // Use the first column as the single inbox stream.
                    cards.sort_by_key(|&index| match event(&all[index], settings) {
                        Some("pending") => 0,
                        Some("conflict") => 1,
                        Some(_) => 2,
                        None => 3,
                    });
                    columns[0] = cards;
                } else {
                    for index in cards {
                        let card = &all[index];
                        has_issues |= card["kind"] == "issue";
                        if let Some(column) = COLUMNS
                            .iter()
                            .position(|(state, _, _)| card["status"] == *state)
                        {
                            columns[column].push(index);
                        }
                    }
                }
            }
            // Even an empty PC or a collapsed group needs a drop target.
            let height = columns.iter().map(Vec::len).max().unwrap_or(0).max(1);
            self.lanes.push(Lane {
                key: group,
                caption,
                count,
                collapsed,
                has_issues,
                columns,
                range: start..start + height,
            });
            start += height;
        }
        start
    }

    fn row(&self, index: usize) -> (&Lane, usize) {
        let lane = &self.lanes[self.lanes.partition_point(|lane| lane.range.end <= index)];
        (lane, index - lane.range.start)
    }
}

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
        let board = col()
            .id("board-scroll")
            .overflow_x_scroll()
            .restrict_scroll_to_axis()
            .flex_1()
            .min_h_0()
            .p_4();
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
            return board.overflow_y_scroll().child(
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
        let rows = self.board_state.rows(
            &self.data,
            cards,
            self.group,
            self.page == Page::Inbox,
            self.filters.show_done,
            &self.collapsed,
        );
        let width = if self.filters.show_done { 816. } else { 600. };
        board.child(
            gpui::list(
                self.board_state.list.clone(),
                cx.processor(move |app, index, _, cx| {
                    let (lane, offset) = rows.row(index);
                    app.board_row(lane, offset, index, cx).into_any_element()
                }),
            )
            .flex_1()
            .min_h_0()
            .min_w(px(width))
            .w_full(),
        )
    }

    fn board_row(
        &self,
        group: &Lane,
        offset: usize,
        index: usize,
        cx: &Context<Self>,
    ) -> impl IntoElement {
        let first = offset == 0;
        let last = index + 1 == group.range.end;
        let mut lane = col().w_full().id(("lane", index));
        if first && self.group != Group::Flat {
            let key = group.key.clone();
            let heading = row()
                .id(("group", index))
                .h(px(36.))
                .px_2()
                .rounded_md()
                .cursor_pointer()
                .hover(|el| el.bg(rgb(TINT)))
                .child(if group.collapsed {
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
                        .child(group.caption.clone()),
                )
                .child(tag(group.count.to_string(), BLUE))
                .when(
                    self.group == Group::Pc
                        && !group.key.is_empty()
                        && group.key == s(&self.data["settings"], "node_id"),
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
        if self.group == Group::Pc && !group.key.is_empty() {
            let group = group.key.clone();
            lane = lane
                .drag_over::<Drag>(|style, _, _, _| style.bg(rgb(TINT)))
                .on_drop(cx.listener(move |app, drag: &Drag, _, cx| {
                    app.submit("assign", json!({"card":drag.id,"to":{"node":group}}));
                    cx.notify();
                }));
        }
        let cards = list(&self.data, "cards");
        if !group.collapsed {
            let mut tiles = group
                .render_tiles(offset, |i| self.tile(&cards[i], cx))
                .into_iter();
            if self.page == Page::Inbox {
                if let Some(tile) = tiles.next().flatten() {
                    lane = lane.child(tile);
                }
                if !last {
                    lane = lane.pb_2();
                }
            } else {
                let mut columns = div().flex().gap_3().w_full();
                for (((state, icon, color), items), tile) in
                    COLUMNS.into_iter().zip(&group.columns).zip(tiles)
                {
                    if state == "done" && !self.filters.show_done {
                        continue;
                    }
                    let mut column = col()
                        .id((state, index))
                        .flex_1()
                        .min_w_0()
                        .bg(rgb(0xe9eef6))
                        .gap(px(10.))
                        .px_2()
                        .pt(px(10.))
                        .when(last, |el| el.pb_2().rounded_b(px(8.)));
                    if first {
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
                        column = column.min_h(px(120.)).rounded_t(px(8.)).pt_2().child(
                            col().gap_0().px_1().py_1().child(heading).when(
                                group.has_issues,
                                |el| {
                                    let key = format!("issue_hint.{state}");
                                    el.child(small(t!(&key).into_owned()).line_height(px(18.)))
                                },
                            ),
                        );
                        if items.is_empty() {
                            column =
                                column.child(small(t!("empty").into_owned()).p_3().text_center());
                        }
                    }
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
                    if let Some(tile) = tile {
                        column = column.child(tile);
                    }
                    columns = columns.child(column);
                }
                lane = lane.child(columns);
            }
        }
        lane.when(last, |el| el.pb_4())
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_row_only_visits_its_cards_even_in_one_long_column() {
        for count in [30, 300, 3_000] {
            let data = json!({"cards": vec![json!({"status":"todo","repo":"org/repo","kind":"request","approved":false}); count]});
            let cards = list(&data, "cards");
            let state = BoardState::default();
            for (group, inbox) in [
                (Group::Flat, false),
                (Group::Pc, false),
                (Group::Repo, false),
                (Group::Flat, true),
            ] {
                let rows = state.rows(
                    &data,
                    cards.iter().collect(),
                    group,
                    inbox,
                    false,
                    &BTreeSet::new(),
                );
                assert_eq!(state.list.item_count(), count);
                for start in [0, count / 2, count - 6] {
                    let mut rendered = Vec::new();
                    for index in start..start + 6 {
                        let (lane, offset) = rows.row(index);
                        lane.render_tiles(offset, |i| rendered.push(i));
                    }
                    assert_eq!(rendered, (start..start + 6).collect::<Vec<_>>());
                }
            }
        }
    }

    #[test]
    fn empty_pc_and_collapsed_groups_keep_a_drop_target() {
        let data = json!({
            "settings":{"node_id":"home","name":"Home"},
            "peers":[{"node_id":"work","name":"Work"}],
            "cards":[{"status":"todo","to":{"node":"home"}},{"status":"todo","holder":{"node_id":"home"}}]
        });
        let state = BoardState::default();
        let cards = list(&data, "cards");
        let rows = state.rows(
            &data,
            cards.iter().collect(),
            Group::Pc,
            false,
            false,
            &BTreeSet::from(["home".to_owned()]),
        );
        assert_eq!(state.list.item_count(), 2);
        let (home, _) = rows.row(0);
        assert!(home.collapsed);
        assert_eq!(home.count, 2);
        assert!(home.columns.iter().all(Vec::is_empty));
        let (work, _) = rows.row(1);
        assert_eq!(work.key, "work");
        assert_eq!(work.count, 0);
        assert!(!work.collapsed);
    }

    #[test]
    fn inbox_uses_stable_priorities_and_board_respects_hidden_done_column() {
        let data = json!({"cards":[
            {"status":"doing","holder":{"state":"interrupted"}},
            {"status":"review","conflict":true},
            {"status":"todo","kind":"request","approved":false},
            {"status":"todo","kind":"request","approved":false},
            {"status":"done"}
        ]});
        let state = BoardState::default();
        let mut index = CardIndex::default();
        index.update(&data);
        let mut rows = |inbox, show_done| {
            let filters = CardFilters {
                show_done,
                ..Default::default()
            };
            let cards = index.results(&data, &filters, inbox).cards;
            state.rows(
                &data,
                cards,
                Group::Flat,
                inbox,
                show_done,
                &BTreeSet::new(),
            )
        };
        assert_eq!(rows(true, false).row(0).0.columns[0], [2, 3, 1, 0]);
        assert_eq!(
            rows(false, false).row(0).0.columns,
            [vec![2, 3], vec![0], vec![1], vec![]]
        );
        assert_eq!(rows(false, true).row(0).0.columns[3], [4]);
        assert_eq!(state.list.item_count(), 2);
    }

    #[test]
    fn selection_reuses_measurements_and_filtered_rows_keep_the_scroll_anchor() {
        let mut data = json!({"cards":vec![json!({"status":"todo"}); 10]});
        let mut state = BoardState::default();
        let rows = |state: &BoardState, data: &Value, first| {
            let cards = list(data, "cards")[first..first + 6].iter().collect();
            state.rows(data, cards, Group::Flat, false, false, &BTreeSet::new())
        };
        let original = rows(&state, &data, 0);
        let anchor = gpui::ListOffset {
            item_ix: 3,
            offset_in_item: px(12.),
        };
        state.list.scroll_to(anchor);
        assert!(Rc::ptr_eq(&original, &rows(&state, &data, 0)));
        let filtered = rows(&state, &data, 2);
        assert_eq!(filtered.row(3).0.columns[0][3], 5);
        assert_eq!(state.list.logical_scroll_top(), anchor);
        data["cards"][5]["status"] = json!("doing");
        state.invalidate();
        assert_eq!(rows(&state, &data, 2).row(0).0.columns[1], [5]);
        assert_eq!(state.list.logical_scroll_top(), anchor);
    }
}
