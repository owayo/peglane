use super::*;
use gpui::{HighlightStyle, StyledText};
use pulldown_cmark::{Event, Parser, Tag, TagEnd};

pub(super) fn release_confirmation(card: &Value) -> Option<(&'static str, Value)> {
    card["holder"].is_object().then(|| {
        (
            "force_release",
            json!({"card":card["id"],"generation":card["generation"],"stamp":card["stamp"]}),
        )
    })
}

impl Screen {
    pub(super) fn detail(&self, cx: &Context<Self>) -> impl IntoElement {
        let card = list(&self.data, "cards")
            .iter()
            .find(|card| card["id"] == self.selected)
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
                            app.inform(t!("copied_id").into_owned());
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
        for body in [s(card, "body"), s(offer, "note")] {
            if !body.is_empty() {
                pane = pane.child(
                    col()
                        .gap_1()
                        .child(small(t!("preview").into_owned()))
                        .children(markdown(body)),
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
        for message in list(card, "thread") {
            pane = pane.child(
                col()
                    .gap_1()
                    .border_t_1()
                    .border_color(rgb(LINE))
                    .pt_2()
                    .child(small(format!(
                        "{}  ·  {}",
                        s(message, "author"),
                        age(s(message, "at"))
                    )))
                    .children(markdown(s(message, "note"))),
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
fn github_url(card: &Value) -> Option<String> {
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

// Markdown is rendered as native text only. Do not fetch linked images or run HTML.
fn markdown(source: &str) -> Vec<Div> {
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
                    blocks.push(
                        div()
                            .line_height(px(21.))
                            .when(heading, |el| {
                                el.font_weight(FontWeight::SEMIBOLD).text_size(px(16.))
                            })
                            .when(code, |el| el.bg(rgb(BG)).p_2().rounded_md())
                            .child(
                                StyledText::new(std::mem::take(&mut text))
                                    .with_highlights(std::mem::take(&mut highlights)),
                            ),
                    );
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
