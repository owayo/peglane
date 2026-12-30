use super::*;
use gpui::{HighlightStyle, StyledText};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};
use std::{collections::HashMap, ops::Range};

pub(super) fn release_confirmation(card: &Value) -> Option<(&'static str, Value)> {
    card["holder"].is_object().then(|| {
        (
            "force_release",
            json!({"card":card["id"],"generation":card["generation"],"stamp":card["stamp"]}),
        )
    })
}

// The summary owns live presence and actions. Never show an older request
// body alongside an approval button for a different revision.
fn detail_content<'a>(card: &'a Value, detail: &'a Value) -> Option<&'a Value> {
    if !card["thread_count"].is_u64() {
        return Some(card); // Older daemons send complete cards.
    }
    (detail["id"] == card["id"] && detail["approval_hash"] == card["approval_hash"])
        .then_some(detail)
}

impl Screen {
    pub(super) fn detail(&mut self, cx: &Context<Self>) -> impl IntoElement {
        let card = self
            .card_index
            .get(&self.data, &self.selected)
            .expect("selected card");
        let fields = self.fields.as_ref().expect("detail fields");
        let mut pane = col()
            .id("detail")
            .w(px(336.))
            .h_full()
            .flex_none()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(rgb(LINE))
            .bg(rgb(WHITE))
            .p_4()
            .gap_3()
            .child(
                row()
                    .justify_between()
                    .child(small(self.selected.clone()).flex_1().min_w_0().truncate())
                    .child(
                        btn("copy-id", t!("copy_id").into_owned(), cx, |app, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(app.selected.clone()));
                            app.inform("copied_id");
                        })
                        .ghost(),
                    )
                    .child(
                        btn("close", t!("close").into_owned(), cx, |app, _| {
                            app.select("")
                        })
                        .ghost(),
                    ),
            )
            .child(title(s(card, "title").to_owned()));
        if card["holder"].is_object() {
            pane = pane.child(small(person(&card["holder"], &self.data)).text_color(rgb(BLUE)));
        }
        let Some(content) = detail_content(card, &self.detail_card) else {
            return if self.worker.loading_detail() {
                pane.child(Spinner::new().with_size(px(20.)).color(rgb(BLUE).into()))
            } else {
                pane.child(btn(
                    "load-detail",
                    t!("open_details").into_owned(),
                    cx,
                    |app, _| {
                        app.error = None;
                        app.worker.request_detail(&app.selected);
                    },
                ))
            };
        };
        self.detail_cache.prepare(content);
        let settings = &self.data["settings"];
        if let Some(action) = inbox_action(card, settings) {
            pane = pane.child(self.next_step(card, action));
        } else if card["handoff"].is_object() {
            pane = pane.child(board::badges(card));
        }
        let repo = s(card, "repo").to_owned();
        if !repo.is_empty() && !list(settings, "repos").iter().any(|r| r == &repo) {
            let mut repos = list(settings, "repos").to_vec();
            repos.push(json!(repo));
            pane = pane.child(call("watch", "settings", json!({"repos":repos}), cx));
        }
        if let Some(url) = github_url(card) {
            pane = pane.child(
                btn("github", t!("github").into_owned(), cx, move |_, cx| {
                    cx.open_url(&url)
                })
                .link(),
            );
        }
        if let Some(number) = card["pr"].as_u64() {
            let source = card["pr_repo"].as_str().unwrap_or(&repo);
            if let Some(url) = github_url(&json!({"kind":"pr","repo":source,"number":number})) {
                pane = pane.child(
                    btn(
                        "linked-pr",
                        format!("PR · {source}#{number}"),
                        cx,
                        move |_, cx| cx.open_url(&url),
                    )
                    .link(),
                );
            }
        }
        let branch = s(&card["holder"], "branch");
        if !branch.is_empty() {
            pane = pane.child(small(branch.to_owned()));
        }
        if let Some(parent) = card["parent"].as_str() {
            pane = pane.child(small(format!("{} · {parent}", t!("parent"))));
        }
        let offer = &card["handoff"];
        let to = if offer.is_object() {
            &offer["to"]
        } else {
            &card["to"]
        };
        let dest = address(to, &self.data);
        pane = pane.child(small(format!(
            "{} · {}",
            t!("destination"),
            if dest.is_empty() {
                t!("all").into_owned()
            } else {
                dest
            }
        )));
        for body in &self.detail_cache.previews {
            if !body.source.is_empty() {
                pane = pane.child(
                    col()
                        .gap_1()
                        .child(small(t!("preview").into_owned()))
                        .children(body.blocks.iter().map(MarkdownBlock::render)),
                );
            }
        }
        if !list(card, "attachments").is_empty() {
            pane = pane.child(title(t!("attachment").into_owned()));
            for (i, item) in list(card, "attachments").iter().enumerate() {
                let name = s(item, "name").to_owned();
                let hash = s(item, "hash").to_owned();
                pane = pane.child(
                    col()
                        .gap_1()
                        .child(
                            row()
                                .justify_between()
                                .child(small(name.clone()).flex_1())
                                .child(btn(
                                    format!("save-{i}"),
                                    t!("save").into_owned(),
                                    cx,
                                    move |app, cx| app.save_attachment(&hash, &name, cx),
                                )),
                        )
                        .child(small(format!("{} B · {}", item["size"], s(item, "hash")))),
                );
            }
        }
        if pending(card) {
            let label = if offer["approved"] == false {
                "approve_handoff"
            } else {
                "approve_request"
            };
            pane = pane.child(
                call(
                    label,
                    "approve",
                    json!({"card":self.selected,"approval_hash":card["approval_hash"]}),
                    cx,
                )
                .primary()
                .disabled(self.worker.busy() || self.disconnected.is_some()),
            );
        } else if card["status"] != "done"
            && (card["holder"].is_null() || offer["approved"] == true)
        {
            if local(to, settings) {
                let mut buttons = wrap();
                for provider in ["claude-code", "codex"] {
                    if matches!(s(to, "provider"), "" | "any") || to["provider"] == provider {
                        let available = self.data["local_agents"][provider]["can_launch"] == true
                            || settings["templates"][provider].is_array();
                        buttons = buttons.child(
                            btn(provider, provider_name(provider), cx, move |app, _| {
                                app.submit(
                                    "launch",
                                    json!({"card":app.selected,"provider":provider}),
                                );
                            })
                            .primary()
                            .disabled(
                                self.worker.busy() || self.disconnected.is_some() || !available,
                            ),
                        );
                    }
                }
                pane = pane.child(col().child(small(t!("start").into_owned())).child(buttons));
            } else {
                pane = pane.child(small(t!("unavailable").into_owned()));
            }
        }
        let release = release_confirmation(card);
        if let Some((method, args)) = &self.confirm
            && self.confirm == release
        {
            pane = pane.child(
                panel().child(t!("confirm_release").into_owned()).child(
                    wrap()
                        .child(call("release", method, args.clone(), cx).danger())
                        .child(btn("cancel", t!("cancel").into_owned(), cx, |app, _| {
                            app.confirm = None
                        })),
                ),
            );
        } else {
            let mut actions = wrap();
            if release.is_some() {
                actions = actions.child(
                    btn("release", t!("release").into_owned(), cx, move |app, _| {
                        app.confirm = release.clone()
                    })
                    .danger(),
                );
            }
            if card["kind"] == "request" && card["status"] != "done" && !pending(card) {
                actions = actions.child(call(
                    "complete",
                    "complete",
                    json!({"card":self.selected}),
                    cx,
                ));
            }
            pane = pane.child(actions);
        }
        if card["status"] != "done" {
            pane = pane.child(fields.destination_controls(self, cx)).child(btn(
                "assign",
                t!("assign").into_owned(),
                cx,
                |app, cx| {
                    if let Some(fields) = &app.fields {
                        app.submit(
                            "assign",
                            json!({"card":app.selected,"to":fields.destination(cx)}),
                        );
                    }
                },
            ));
        }
        pane = pane.child(title(t!("thread").into_owned()));
        for (message, note) in list(content, "thread")
            .iter()
            .zip(&self.detail_cache.history)
        {
            pane = pane.child(
                col()
                    .gap_1()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .pt_2()
                    .child(small(history_label(message)))
                    .children(note.blocks.iter().map(MarkdownBlock::render)),
            );
        }
        let mut actions = wrap()
            .child(
                btn("comment", t!("comment").into_owned(), cx, |app, cx| {
                    if let Some(fields) = &app.fields {
                        app.submit(
                            "comment",
                            json!({"card":app.selected,"note":fields.note(cx)}),
                        );
                    }
                })
                .primary(),
            )
            .child(btn("attach", t!("attach").into_owned(), cx, |app, cx| {
                app.attach(cx)
            }));
        if card["holder"].is_object() {
            actions=actions.child(btn("offer",t!("offer").into_owned(),cx,|app,cx|{
                if let Some(fields)=&app.fields {
                    app.submit("task_handoff",json!({"card":app.selected,"note":fields.note(cx),"to":fields.destination(cx)}));
                }
            }));
        }
        pane.child(fields.note_control(cx)).child(actions)
    }

    fn attach(&self, cx: &mut Context<Self>) {
        let request = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        let card = self.selected.clone();
        cx.spawn(async move |screen, cx| {
            if let Ok(Ok(Some(paths))) = request.await
                && let Some(path) = paths.first()
            {
                let _ = screen.update(cx, |app, cx| {
                    app.submit("attachment_add", json!({"card":card,"path":path}));
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn save_attachment(&self, hash: &str, name: &str, cx: &mut Context<Self>) {
        // Treat filenames as untrusted text, not paths from another PC.
        let name = if name.contains(['/', '\\', ':']) || matches!(name, "." | ".." | "") {
            "attachment"
        } else {
            name
        };
        let Some(home) = std::env::home_dir() else {
            return;
        };
        let request = cx.prompt_for_new_path(&home, Some(name));
        let card = self.selected.clone();
        let hash = hash.to_owned();
        cx.spawn(async move |screen, cx| {
            if let Ok(Ok(Some(path))) = request.await {
                let _ = screen.update(cx, |app, cx| {
                    app.submit(
                        "attachment_save",
                        json!({"card":card,"hash":hash,"path":path}),
                    );
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

// A peer cannot supply a URL scheme or command. Only open canonical GitHub paths.
pub(super) fn github_url(card: &Value) -> Option<String> {
    let (owner, repo) = s(card, "repo").split_once('/')?;
    if ![owner, repo].iter().all(|part| {
        !matches!(*part, "" | "." | "..")
            && part
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
    }) {
        return None;
    }
    let kind = match s(card, "kind") {
        "issue" => "issues",
        "pr" => "pull",
        _ => return None,
    };
    Some(format!(
        "https://github.com/{owner}/{repo}/{kind}/{}",
        card["number"].as_u64()?
    ))
}

fn history_label(message: &Value) -> String {
    format!("{}  ·  {}", s(message, "author"), age(s(message, "at")))
}

#[derive(Default)]
pub(super) struct DetailCache {
    previews: [Rc<Markdown>; 2],
    history: Vec<Rc<Markdown>>,
    #[cfg(test)]
    parses: usize,
}

#[derive(Default)]
struct Markdown {
    source: String,
    blocks: Vec<MarkdownBlock>,
}

impl DetailCache {
    fn prepare<'a>(&mut self, card: &'a Value) {
        let previews = [s(card, "body"), s(&card["handoff"], "note")];
        let notes = list(card, "thread").iter().map(|row| s(row, "note"));
        if self
            .previews
            .iter()
            .map(|doc| doc.source.as_str())
            .eq(previews)
            && self
                .history
                .iter()
                .map(|doc| doc.source.as_str())
                .eq(notes.clone())
        {
            return;
        }

        // Reconcile by exact text, even if late events moved the rows. This
        // temporary index drops every document absent from the new selection.
        let mut known: HashMap<_, _> = self
            .previews
            .iter()
            .chain(&self.history)
            .map(|doc| (doc.source.as_str(), Rc::clone(doc)))
            .collect();
        let mut document = |source: &'a str| {
            Rc::clone(known.entry(source).or_insert_with(|| {
                if source.is_empty() {
                    return Rc::default();
                }
                #[cfg(test)]
                {
                    self.parses += 1;
                }
                Rc::new(Markdown {
                    source: source.to_owned(),
                    blocks: markdown(source),
                })
            }))
        };
        let previews = previews.map(&mut document);
        self.history = notes.map(document).collect();
        self.previews = previews;
    }
}

struct MarkdownBlock {
    text: SharedString,
    highlights: Vec<(Range<usize>, HighlightStyle)>,
    heading: bool,
    code: bool,
}

impl MarkdownBlock {
    fn render(&self) -> Div {
        div()
            .line_height(px(21.))
            .when(self.heading, |el| {
                el.font_weight(FontWeight::SEMIBOLD).text_size(px(16.))
            })
            .when(self.code, |el| el.bg(rgb(BG)).p_2().rounded_md())
            .child(StyledText::new(self.text.clone()).with_highlights(self.highlights.clone()))
    }
}

// Markdown is rendered as native text only. Do not fetch linked images or run HTML.
fn markdown(source: &str) -> Vec<MarkdownBlock> {
    let mut blocks = Vec::new();
    let mut text = String::new();
    let mut highlights = Vec::new();
    let mut strong = 0usize;
    let mut heading = false;
    let mut code = false;
    for event in Parser::new(source) {
        let inline = matches!(event, Event::Code(_));
        match event {
            Event::Start(Tag::Heading { .. }) => heading = true,
            Event::Start(Tag::Strong) => strong += 1,
            Event::End(TagEnd::Strong) => strong = strong.saturating_sub(1),
            Event::Start(Tag::CodeBlock(_)) => code = true,
            Event::Start(Tag::Item) => text.push_str("•  "),
            Event::SoftBreak | Event::HardBreak => text.push('\n'),
            Event::Text(value)
            | Event::Code(value)
            | Event::Html(value)
            | Event::InlineHtml(value) => {
                let start = text.len();
                text.push_str(&value);
                if strong > 0 || inline {
                    highlights.push((
                        start..text.len(),
                        HighlightStyle {
                            font_weight: (strong > 0).then_some(FontWeight::BOLD),
                            color: inline.then(|| rgb(TEAL).into()),
                            ..Default::default()
                        },
                    ));
                }
            }
            Event::End(
                TagEnd::Paragraph
                | TagEnd::Heading(_)
                | TagEnd::Item
                | TagEnd::CodeBlock
                | TagEnd::HtmlBlock,
            ) => {
                if !text.is_empty() {
                    blocks.push(MarkdownBlock {
                        text: std::mem::take(&mut text).into(),
                        highlights: std::mem::take(&mut highlights),
                        heading,
                        code,
                    });
                }
                heading = false;
                code = false;
            }
            _ => {}
        }
    }
    blocks
}

#[test]
fn github_links_ignore_untrusted_url() {
    let mut issue = json!({"kind":"issue","repo":"o/r","number":3,"url":"file:///example"});
    assert_eq!(
        github_url(&issue).as_deref(),
        Some("https://github.com/o/r/issues/3")
    );
    issue["repo"] = json!("a/b/../x");
    assert_eq!(github_url(&issue), None);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compact_cards_use_the_selected_preview_and_updated_history() {
        let mut summary = json!({"id":"R1","thread_count":1,"approval_hash":"first"});
        assert_eq!(thread_count(&summary), 1);
        assert!(detail_content(&summary, &Value::Null).is_none());
        let mut full = json!({"id":"R1","body":"Review this","approval_hash":"first",
            "thread":[{"note":"one"}]});
        let mut cache = DetailCache::default();
        cache.prepare(detail_content(&summary, &full).unwrap());
        assert_eq!(cache.previews[0].source, "Review this");
        assert_eq!(cache.history[0].source, "one");

        summary["thread_count"] = json!(2);
        full["thread"]
            .as_array_mut()
            .unwrap()
            .push(json!({"note":"two"}));
        cache.prepare(detail_content(&summary, &full).unwrap());
        assert_eq!(cache.history[1].source, "two");
        assert_eq!(thread_count(&summary), thread_count(&full));
        assert_eq!(detail_content(&full, &Value::Null), Some(&full));

        summary["approval_hash"] = json!("revised");
        assert!(detail_content(&summary, &full).is_none());
        summary["approval_hash"] = full["approval_hash"].clone();
        summary["id"] = json!("R2");
        assert!(detail_content(&summary, &full).is_none());
    }

    #[test]
    fn history_reuses_text_across_redraw_append_and_late_insertion() {
        for count in [10, 100, 1_000] {
            let thread: Vec<_> = (0..count)
                .map(|i| json!({"note":format!("# {i}\n\n**Hello** `code` 🪶")}))
                .collect();
            let mut card = json!({"body":"Preview","handoff":{"note":"Preview"},"thread":thread});
            let mut cache = DetailCache::default();
            cache.prepare(&card);
            assert_eq!(cache.parses, count + 1);
            assert!(Rc::ptr_eq(&cache.previews[0], &cache.previews[1]));
            let first = Rc::downgrade(&cache.history[0]);
            let rows = cache.history.as_ptr();
            cache.prepare(&card);
            assert_eq!(cache.history.as_ptr(), rows);
            assert_eq!(cache.parses, count + 1);

            card["thread"]
                .as_array_mut()
                .unwrap()
                .push(json!({"note":"tail"}));
            cache.prepare(&card);
            assert_eq!(cache.parses, count + 2);
            card["thread"]
                .as_array_mut()
                .unwrap()
                .insert(0, json!({"note":"late"}));
            cache.prepare(&card);
            assert_eq!(cache.parses, count + 3);
            assert_eq!(cache.history[0].source, "late");
            assert!(Rc::ptr_eq(&first.upgrade().unwrap(), &cache.history[1]));
            assert_eq!(cache.history.last().unwrap().source, "tail");

            card["thread"].as_array_mut().unwrap().remove(1);
            cache.prepare(&card);
            assert!(first.upgrade().is_none());
            assert_eq!(cache.parses, count + 3);
            let last = Rc::downgrade(cache.history.last().unwrap());
            drop(cache);
            assert!(last.upgrade().is_none());
        }
    }

    #[test]
    fn preview_and_history_follow_edits_without_reusing_hidden_text_or_metadata() {
        let mut card = json!({"body":"Old","approved":false,"handoff":{"note":"Draft"},
            "thread":[{"author":"A","at":"first","note":"Old"}]});
        let mut cache = DetailCache::default();
        cache.prepare(&card);
        let draft = Rc::downgrade(&cache.previews[1]);
        assert_eq!(cache.parses, 2);
        card["approved"] = json!(true);
        card["body"] = json!("**New**");
        card["handoff"] = Value::Null;
        card["thread"][0]["note"] = json!("`Edited`");
        cache.prepare(&card);
        assert!(draft.upgrade().is_none());
        assert_eq!(cache.parses, 4);
        assert!(cache.previews[1].blocks.is_empty());
        assert_eq!(cache.previews[0].blocks[0].highlights[0].0, 0..3);
        assert_eq!(cache.history[0].blocks[0].highlights[0].0, 0..6);
        card["thread"][0]["author"] = json!("B");
        card["thread"][0]["at"] = json!("second");
        cache.prepare(&card);
        assert_eq!(cache.parses, 4);
        assert_eq!(history_label(&card["thread"][0]), "B  ·  second");
    }

    #[test]
    fn markdown_keeps_local_formatting_and_only_outputs_text() {
        let blocks =
            markdown("# 🪶\n\n![alt](https://example.com/image) <b>text</b>\n\n```\ncode\n```");
        assert!(blocks[0].heading);
        assert_eq!(blocks[0].text.as_ref(), "🪶");
        assert_eq!(blocks[1].text.as_ref(), "alt <b>text</b>");
        assert!(blocks[2].code);
    }
}
