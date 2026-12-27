use super::*;
use crate::{attachments, launch};
use peglane_core::{
    approved_for, can_resume, denied, github_check, granted, validate_repo, verify,
};
use std::path::Path;
use uuid::Uuid;

fn text<'a>(p: &'a Value, key: &str) -> Result<&'a str> {
    p[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .with_context(|| format!("Missing {key}"))
}

fn route(to: &Value) -> Result<()> {
    ensure!(
        to.is_object()
            && matches!(
                to["os"].as_str(),
                None | Some("windows" | "macos" | "any" | "linux" | "")
            )
            && matches!(
                to["provider"].as_str(),
                None | Some("codex" | "claude-code" | "human" | "any" | "")
            ),
        "Invalid destination"
    );
    Ok(())
}

fn files(c: &Value) -> impl DoubleEndedIterator<Item = &Value> {
    c["attachments"].as_array().into_iter().flatten()
}

fn github_state(account: &github::Account, p: &Value, repo: &str, number: u64) -> Result<Value> {
    let Some(data) = p.get("github_state") else {
        return account.with_client(|client| client.state(repo, number));
    };
    ensure!(
        data.is_object()
            && data
                .get("repo")
                .is_none_or(|r| r.as_str().is_some_and(|v| v.eq_ignore_ascii_case(repo)))
            && data.get("number").is_none_or(|n| n == number),
        "GitHub state does not match the card"
    );
    Ok(data.clone())
}

fn github_completion(account: &github::Account, card: &Value, p: &Value) -> Result<Option<Value>> {
    // A merged PR may have addressed just part of its linked Issue. Always
    // verify the canonical card, even if the caller supplied its PR alias.
    let Some(kind @ ("issue" | "pr")) = card["kind"].as_str() else {
        return Ok(None);
    };
    let data = github_state(
        account,
        p,
        text(card, "repo")?,
        card["number"].as_u64().context("Missing card number")?,
    )?;
    let complete = data.get("kind").is_none_or(|k| *k == card["kind"])
        && github::is_complete(kind, text(&data, "state")?);
    Ok(complete.then_some(data))
}

// A PR can close several Issues. A claim for one must not borrow another
// Issue's generation, or allow two sessions to work on the same PR.
pub(super) fn pr_blocker(
    s: &State,
    pr: &str,
    target: &str,
    actor: &Value,
) -> Result<Option<Value>> {
    for c in s.store.pr_candidates(pr, true)? {
        if c["id"] != target
            && (c["id"] == pr || c["pr"].as_u64().is_some_and(|n| github_id(&c, n) == pr))
            && c["holder"].is_object()
            && (!same(&c["holder"], actor) || c["conflict"] == true)
        {
            return Ok(Some(denied(pr, &c["holder"], "PR already claimed")));
        }
    }
    Ok(None)
}

fn existing(c: &Value, actor: &Value, resume: bool, transfer: bool) -> Option<Value> {
    if c.is_null() {
        return None;
    }
    let id = c["id"].as_str().unwrap_or_default();
    let h = &c["holder"];
    if !approved_for(c, actor) {
        return Some(denied(id, &Value::Null, "Card not found"));
    }
    if c["approved"] != true || c["status"] == "done" {
        return Some(denied(id, h, "Pending approval or complete"));
    }
    if same(h, actor) {
        return Some(granted(c, &[]));
    }
    if transfer {
        if h.is_null() || c["handoff"]["approved"] != true || !addressed(&c["handoff"]["to"], actor)
        {
            return Some(denied(id, h, "No approved handoff to this session"));
        }
    } else if h.is_object() && !(resume && can_resume(c, actor)) {
        return Some(denied(id, h, "Already claimed"));
    } else if !addressed(&c["to"], actor) {
        return Some(denied(id, h, "Different destination"));
    }
    None
}

impl App {
    fn limit(&self) -> u64 {
        self.shared.lock().settings["max_bytes"].as_u64().unwrap()
    }

    pub(super) fn create(&self, p: &Value, actor: &Value, gui: bool) -> Result<Value> {
        let title = text(p, "title")?;
        let to = p.get("to").cloned().unwrap_or_else(|| json!({}));
        route(&to)?;
        let repo = p["repo"]
            .as_str()
            .unwrap_or_default()
            .trim()
            .to_ascii_lowercase();
        if !repo.is_empty() {
            validate_repo(&repo)?;
        }
        let parent = p["parent"]
            .as_str()
            .filter(|s| !s.is_empty())
            .map(canonical)
            .transpose()?;
        if let Some(parent) = &parent {
            let c = self.shared.lock().lookup(parent)?;
            ensure!(
                c.is_object() && (gui || approved_for(&c, actor)),
                "Parent card not found"
            );
        }
        let mut list = vec![];
        for path in p["attach"].as_array().into_iter().flatten() {
            list.push(attachments::add(
                &self.home,
                Path::new(path.as_str().context("Invalid attachment")?),
                self.limit(),
            )?);
        }
        let id = format!("R{}", Uuid::new_v4().simple());
        self.shared.lock().store.append(&id,json!({
            "op":"create","at":now(),"fields":{"title":title,"kind":"request","body":p["body"].as_str().unwrap_or(""),
            "repo":repo,"creator":actor,"approved":gui,"to":to,"attachments":list,"parent":parent}
        }))?;
        Ok(json!({"ok":true,"card":id,"approved":gui}))
    }

    pub(super) fn claim(&self, p: &Value, actor: &Value, transfer: bool) -> Result<Value> {
        self.claim_with_pr_lookup(p, actor, transfer, |repo, number| {
            self.github.with_client(|client| client.state(repo, number))
        })
    }

    pub(super) fn claim_with_pr_lookup(
        &self,
        p: &Value,
        actor: &Value,
        transfer: bool,
        lookup_pr: impl FnOnce(&str, u64) -> Result<Value>,
    ) -> Result<Value> {
        let requested = canonical(text(p, "card")?)?;
        let mut id = requested.clone();
        let resume = p["resume"] == true;
        ensure!(
            !resume || p["confirmed"] != true,
            "Resume and confirmation are separate operations"
        );
        let peers = self.net().peers();
        let explicit_issue = requested.starts_with("gh:")
            && p["github_state"]["kind"] == "pr"
            && p["github_state"]["issue"].is_u64();
        let mut current = if explicit_issue {
            // Resolve the caller's explicit closing Issue before looking up
            // aliases. The same PR may already point to a different Issue.
            Value::Null
        } else {
            let s = self.shared.lock();
            let mut c = s.lookup(&id)?;
            s.decorate(&mut c, &peers);
            if let Some(reply) = existing(&c, actor, resume, transfer) {
                return Ok(reply);
            }
            c
        };
        let mut fields = json!({});
        if let Some((repo, n)) = requested
            .strip_prefix("gh:")
            .and_then(|v| v.split_once('#'))
        {
            if current["holder"].is_null() {
                let number = n.parse()?;
                let data = github_state(&self.github, p, repo, number)?;
                if let Some(reply) = github_check(&requested, &data)?
                    && !(reply["result"] == "needs_confirmation" && p["confirmed"] == true)
                {
                    return Ok(reply);
                }
                fields = sync::github_fields(repo, number, &data);
                if data["kind"] == "pr"
                    && let Some(issue) = data["issue"].as_u64()
                {
                    let issue_repo = data["issue_repo"].as_str().unwrap_or(repo);
                    id = canonical(&format!("{issue_repo}#{issue}"))?;
                    ensure!(id != requested, "A PR cannot close itself");
                    fields = sync::github_fields(
                        issue_repo,
                        issue,
                        &json!({"pr":number,"pr_repo":repo}),
                    );
                    current = self.shared.lock().lookup(&id)?;
                }
            }
        } else {
            ensure!(current.is_object(), "Request not found");
        }
        if let Some(key) = current["id"].as_str() {
            id = key.to_owned();
        }
        let pr = fields["pr"].is_number() || fields["kind"] == "pr";
        // A manually linked PR may be missing from the Issue's closing
        // references even while open. Check that PR itself outside the lock.
        let unlink = if !pr
            && id == requested
            && current["kind"] == "issue"
            && current["holder"].is_null()
            && let Some(number) = current["pr"].as_u64()
        {
            let repo = if current["pr_repo"].is_null() {
                text(&current, "repo")?
            } else {
                text(&current, "pr_repo")?
            };
            let linked = lookup_pr(repo, number)?;
            linked["kind"] == "pr"
                && linked["number"] == number
                && linked["repo"]
                    .as_str()
                    .is_some_and(|r| r.eq_ignore_ascii_case(repo))
                && matches!(linked["state"].as_str(), Some("closed" | "merged"))
        } else {
            false
        };
        let proposal = {
            let mut s = self.shared.lock();
            if pr && let Some(reply) = pr_blocker(&s, &requested, &id, actor)? {
                return Ok(reply);
            }
            let mut c = s.lookup(&id)?;
            if unlink {
                if c != current {
                    return Ok(denied(
                        &id,
                        &c["holder"],
                        "Card changed while checking the PR",
                    ));
                }
                c = s.write(
                    &c,
                    actor,
                    json!({"op":"patch","fields":{"pr":null,"pr_repo":null}}),
                )?;
            }
            s.decorate(&mut c, &peers);
            if c["kind"] == "issue"
                && let Some(link) = c["pr"].as_u64()
                && github_id(&c, link) != requested
                && (pr || c["holder"].is_null())
            {
                return Ok(denied(&id, &c["holder"], "Issue already has an open PR"));
            }
            if let Some(reply) = existing(&c, actor, resume, transfer) {
                if reply["ok"] == true && fields["pr"].is_number() && c["pr"] != fields["pr"] {
                    // A session may first claim the Issue and later discover a PR that closes it.
                    s.write(
                        &c,
                        actor,
                        json!({"op":"patch", "fields":{
                            "pr": fields["pr"], "pr_repo": fields["pr_repo"]
                        }}),
                    )?;
                }
                return Ok(reply);
            }
            if transfer {
                ensure!(
                    p["approval_hash"] == c["approval_hash"] && c["stamp"] == p["owner"],
                    "Handoff changed, review it again"
                );
            }
            let mut holder = actor.clone();
            holder["since"] = json!(now());
            let mut proposal = json!({"card":id,"stamp":s.store.stamp(),"base":generation(&c),"owner":c["stamp"],
                "holder":holder,"replace":transfer||resume,"handoff":transfer,"approval_hash":c["approval_hash"]});
            if pr {
                proposal["pr_id"] = json!(requested);
            }
            if let Some(reply) = s.ballots.begin(&proposal)? {
                return Ok(reply);
            }
            proposal
        };
        // A simultaneous peer vote must be able to observe our pending proposal.
        let replies = self.net().vote(proposal.clone());
        let mut s = self.shared.lock();
        s.ballots.finish(&id);
        let mut unconfirmed = vec![];
        for (peer, response) in replies {
            match response {
                None => unconfirmed.push(peer.name),
                Some(reply) if reply["ok"] != true => {
                    return Ok(denied(&id, &reply["holder"], "A peer refused this claim"));
                }
                _ => {}
            }
        }
        if pr && let Some(reply) = pr_blocker(&s, &requested, &id, actor)? {
            return Ok(reply);
        }
        let c = s.lookup(&id)?;
        if c["approved"] == false || (transfer && c["handoff"]["approved"] != true) {
            return Ok(denied(&id, &c["holder"], "Approval changed during vote"));
        }
        if generation(&c) != proposal["base"].as_u64().unwrap()
            || c["stamp"] != proposal["owner"]
            || c["approval_hash"] != proposal["approval_hash"]
            || (unlink && c["pr"].is_number())
            || c["status"] == "done"
        {
            return Ok(denied(&id, &c["holder"], "Card changed during vote"));
        }
        let mut action = proposal;
        action["op"] = json!("claim");
        action["fields"] = fields;
        action["author"] = json!(display(actor));
        action["note"] = json!(if transfer {
            "Handoff accepted"
        } else {
            "Claimed"
        });
        action["at"] = json!(now());
        s.store.append(&id, action)?;
        let result = s.lookup(&id)?;
        if !verify(&result, actor, None) {
            return Ok(denied(&id, &result["holder"], "Conflicting claim"));
        }
        Ok(granted(&result, &unconfirmed))
    }

    pub(super) fn launch(&self, p: &Value) -> Result<Value> {
        let provider = text(p, "provider")?;
        let agent = Agent::from_provider(provider)?;
        let (card, settings) = {
            let s = self.shared.lock();
            (s.card(p)?, s.settings.clone())
        };
        let transfer = card["handoff"].is_object();
        let probe = json!({"node_id":settings["node_id"],"node":settings["name"],"os":settings["os"],"provider":provider});
        if let Some(reply) = existing(&card, &probe, false, transfer) {
            return Ok(reply);
        }
        ensure!(
            settings["templates"][provider].is_array() || agent.can_launch(),
            "No supported launcher for {} was found on PATH",
            agent.command()
        );
        let cwd = launch::clone_path(&settings, &card)?;
        if transfer && let Some(bundle) = files(&card).rev().find(|a| a["kind"] == "git") {
            self.fetch(bundle)?;
            attachments::fetch_git(&self.home, &cwd, text(&card, "id")?, bundle, self.limit())?;
        }
        let actor = sessions::reservation(&settings, provider, &cwd);
        self.shared.lock().sessions.restore(&actor);
        let run = text(&actor, "run_id")?;
        let claim = self.claim(
            &json!({"card":card["id"],"approval_hash":card["approval_hash"],"owner":card["stamp"]}),
            &actor,
            transfer,
        );
        if !matches!(&claim,Ok(v) if v["ok"]==true) {
            self.shared.lock().sessions.remove(run);
            return claim;
        }
        self.net().notify();
        if let Err(e) = launch::start(&settings, &card, &actor) {
            let mut s = self.shared.lock();
            s.sessions.remove(run);
            s.expire(&actor)?;
            drop(s);
            self.net().notify();
            return Err(e);
        }
        claim
    }

    pub(super) fn task(&self, method: &str, p: &Value, actor: &Value, gui: bool) -> Result<Value> {
        let mut card = self.shared.request_lock(method)?.card(p)?;
        if !gui {
            card = visible(card, actor).context("Card not found")?;
        }
        let id = text(&card, "id")?.to_owned();
        match method {
            "task_get" => {
                let mut missing = vec![];
                let mut checked = HashMap::new();
                for a in files(&card) {
                    // Multiple names can refer to one object. Preserve the original missing list.
                    let key = (a["hash"].as_str(), a["size"].as_u64());
                    if *checked.entry(key).or_insert_with(|| self.fetch(a).is_err()) {
                        missing.push(a["hash"].clone());
                    }
                }
                let peers = self.net().peers();
                self.shared.lock().decorate(&mut card, &peers);
                peglane_core::coordination::hide(&mut card);
                card.as_object_mut().unwrap().remove("previous");
                return Ok(json!({"ok":true,"card":card,"external_input":true,"missing":missing}));
            }
            "attachment_save" => {
                let a = files(&card)
                    .find(|a| a["hash"] == p["hash"])
                    .context("Attachment not found")?;
                attachments::save_with_fetch(
                    &self.home,
                    a,
                    Path::new(text(p, "path")?),
                    self.limit(),
                    || self.fetch(a),
                )?;
                return Ok(json!({"ok":true}));
            }
            "fetch_git" => {
                ensure!(
                    card["handoff"].is_null() || card["handoff"]["approved"] == true,
                    "Pending handoff approval"
                );
                let a = files(&card)
                    .rev()
                    .find(|a| a["kind"] == "git")
                    .context("No git bundle")?;
                self.fetch(a)?;
                let git_ref = attachments::fetch_git(
                    &self.home,
                    Path::new(text(actor, "cwd")?),
                    &id,
                    a,
                    self.limit(),
                )?;
                return Ok(json!({"ok":true,"ref":git_ref}));
            }
            _ => {}
        }
        let expected = p["generation"].as_u64();
        let mine = verify(&card, actor, expected);
        let creator = same(&card["creator"], actor);
        if expected.is_some_and(|g| g != generation(&card)) {
            return Ok(denied(&id, &card["holder"], "Generation changed"));
        }
        let mut attachment = Value::Null;
        let action = match method {
            "task_verify" if mine && card["pr_conflict"] == true => {
                let mut reply = denied(&id, &card["holder"], "Another session holds the same PR");
                reply["conflict"] = json!(true);
                reply["coordinate_pr"] = json!(peglane_core::coordination::linked_pr(&card));
                return Ok(reply);
            }
            "task_verify" if mine => return Ok(granted(&card, &[])),
            "task_release" if mine => {
                let completed = p["completed"] == true;
                let completion = if completed && expected.is_some() && card["conflict"] != true {
                    github_completion(&self.github, &card, p)?
                } else {
                    None
                };
                if completed && completion.is_none() {
                    return Ok(denied(
                        &id,
                        &card["holder"],
                        "Completion requires the current, uncontested generation and a closed Issue or merged PR",
                    ));
                }
                let mut release = json!({"op":"release","completed":completed,"note":p["reason"].as_str().unwrap_or(if completed {"Completed"} else {"Released"})});
                if card["kind"] == "issue"
                    && let Some(at) = completion.as_ref().and_then(github::closed_at)
                {
                    release["closed_at"] = json!(at);
                }
                release
            }
            "force_release" if gui && expected.is_some() => {
                if !p["stamp"].is_object() || p["stamp"] != card["stamp"] {
                    return Ok(denied(&id, &card["holder"], "Claim changed, review again"));
                }
                json!({"op":"release","note":"Released by user"})
            }
            "approve" if gui => {
                ensure!(
                    text(p, "approval_hash")? == card["approval_hash"],
                    "Card changed, review again"
                );
                json!({"op":"approve","approval_hash":p["approval_hash"],"note":"Approved"})
            }
            "task_handoff" if mine || gui => {
                ensure!(
                    card["holder"].is_object() && card["approved"] == true,
                    "An active claim is required"
                );
                route(&p["to"])?;
                json!({"op":"handoff","handoff":{"to":p["to"],"note":text(p,"note")?,"approved":gui}})
            }
            "assign" if gui => {
                route(&p["to"])?;
                json!({"op":"patch","fields":{"to":p["to"]}})
            }
            "complete" if gui && card["kind"] == "request" => {
                json!({"op":"patch","fields":{"status":"done"},"note":"Completed"})
            }
            "comment" if gui => json!({"op":"comment","note":text(p,"note")?}),
            "task_update" => {
                let mut fields = json!({});
                for k in ["title", "body", "to"] {
                    if !p[k].is_null() {
                        ensure!(
                            creator && card["kind"] == "request" && card["holder"].is_null(),
                            "Only the requester may edit an unclaimed request"
                        );
                        if k == "to" {
                            route(&p[k])?;
                        }
                        fields[k] = p[k].clone();
                    }
                }
                if let Some(pr) = p["pr"].as_u64() {
                    ensure!(
                        mine && card["kind"] == "issue" && pr > 0,
                        "Only the issue holder may link a PR"
                    );
                    fields["pr"] = json!(pr);
                    fields["pr_repo"] = card["repo"].clone();
                }
                if let Some(status) = p["status"].as_str() {
                    ensure!(
                        card["kind"] == "request"
                            && ((mine && status == "review")
                                || (creator && status == "done" && card["status"] == "review"))
                            || mine && fields["pr"].is_number() && status == "review",
                        "Invalid transition"
                    );
                    fields["status"] = json!(status);
                }
                ensure!(mine || creator, "Claim required");
                let mut a = json!({"op":"patch","fields":fields,"note":p["note"]});
                if a["note"].is_null() && fields["pr"].is_number() {
                    a["note"] = json!(format!("PR #{}", fields["pr"]));
                }
                a
            }
            "attachment_add" | "attach_git"
                if gui || mine || (creator && card["holder"].is_null()) =>
            {
                attachment = if method == "attach_git" {
                    attachments::attach_git(
                        &self.home,
                        Path::new(text(actor, "cwd")?),
                        p["range"].as_str(),
                        self.limit(),
                    )?
                } else {
                    attachments::add(&self.home, Path::new(text(p, "path")?), self.limit())?
                };
                json!({"op":"attachment","attachment":attachment})
            }
            _ => {
                return Ok(denied(
                    &id,
                    &card["holder"],
                    "Claim required or generation changed",
                ));
            }
        };
        let mut s = self.shared.lock();
        let current = s.lookup(&id)?;
        if action["completed"] == true
            && (current["conflict"] == true || !verify(&current, actor, expected))
        {
            return Ok(denied(
                &id,
                &current["holder"],
                "Claim changed while checking GitHub",
            ));
        }
        ensure!(
            current["stamp"] == card["stamp"]
                && generation(&current) == generation(&card)
                && current["approval_hash"] == card["approval_hash"],
            "Card changed, retry"
        );
        if let Some(number) = action["fields"]["pr"].as_u64() {
            let pr = github_id(&action["fields"], number);
            if let Some(reply) = pr_blocker(&s, &pr, &id, actor)? {
                return Ok(reply);
            }
            if let Some(proposal) = s.ballots.pr_contender(&pr, actor) {
                return Ok(denied(
                    &pr,
                    &proposal["holder"],
                    "A local claim is in progress",
                ));
            }
        }
        let updated = s.write(&current, actor, action)?;
        Ok(
            json!({"ok":true,"card":id,"generation":updated["generation"],"attachment":attachment,"warning":attachment["warning"]}),
        )
    }
}
