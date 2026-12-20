//! Operator proposals are local host state. Only reviewed text enters a turn.
use super::*;
use crate::web_state::{load_profiles_data, project_state_path};
use std::fs;

pub(super) fn action(host: &Host, params: &Params, text: &str) -> Result<String, Failure> {
    let p = selected(host, params)?;
    let (path, id) = session(&p, params)?;
    if id.as_str() != "chat" || params["key"].starts_with(".eve-chat-board-") {
        return Err((409, "Select a writable parent chat"));
    }
    let op = params.get("op").map(String::as_str).unwrap_or("read");
    if op == "steer" {
        let mut runs = host.runs.lock().expect("run table");
        let run = runs
            .entries
            .get_mut(&(p.id.clone(), params["key"].clone()))
            .ok_or((409, "Run missing"))?;
        run.poll();
        if host.demo
            || run.child.is_none()
            || run.state != "running"
            || params.get("run") != Some(&run.id.to_string())
        {
            return Err((409, "This run cannot accept steering"));
        }
        let token = params
            .get("token")
            .filter(|t| t.len() == 36 && t.bytes().all(|b| b.is_ascii_hexdigit() || b == b'-'))
            .ok_or((400, "Invalid token"))?;
        if text.trim().is_empty()
            || text.trim_start().starts_with(['!', '/'])
            || text.contains('\0')
        {
            return Err((400, "Steer accepts plain instructions only"));
        }
        inbox::append(
            &inbox::inbox_path(&path),
            &InboxMessage {
                token: token.clone(),
                session: id.as_str().into(),
                text: text.into(),
            },
        )
        .map_err(|_| (500, "Cannot queue steering instruction"))?;
        return Ok("{}".into());
    }
    if op == "reverse" {
        if text.is_empty()
            || text.len() > 128
            || !text
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
        {
            return Err((400, "Invalid recovery ID"));
        }
        let edits = crate::recovery::read(&path.join("segments"), id, Some(text))
            .map_err(|_| (409, "Cannot read recovery evidence"))?;
        if edits.len() != 1 || edits[0].inverse(&p.dir).is_err() {
            return Err((409, "Changed or ambiguous edit. Review manually."));
        }
        return launch(host, params, &format!("/recover apply {text}"), None, true);
    }
    let file = project_state_path(&path)?.with_extension("proposal");
    fs::create_dir_all(file.parent().expect("state directory"))
        .map_err(|_| (500, "Cannot open proposal storage"))?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(file.with_extension("proposal-lock"))
        .map_err(|_| (500, "Cannot open proposal lock"))?;
    lock.try_lock().map_err(|_| (409, "Proposal busy"))?;
    let old = match fs::read_to_string(&file) {
        Ok(data) => data,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{}".into(),
        Err(_) => return Err((500, "Cannot read proposal")),
    };
    let doc = eve_provider::parse_json(old.as_bytes()).map_err(|_| (409, "Invalid proposal"))?;
    let field = |key| {
        doc.get(key)
            .and_then(eve_provider::JVal::as_str)
            .unwrap_or("")
    };
    let destination = path.to_str().ok_or((400, "Invalid project path"))?;
    if old != "{}" && field("destination") != destination {
        return Err((409, "Destination mismatch"));
    }
    if op == "read" {
        return Ok(old);
    }
    let rev = field("revision").parse::<u64>().unwrap_or(0);
    if params.get("revision") != Some(&rev.to_string()) {
        return Err((409, "Stale revision. Reopen the proposal."));
    }
    let high = session_high_water(&path, id)
        .ok_or((409, "Missing journal"))?
        .to_string();
    let profile = load_profiles_data().active_id;
    let policy = stored_policy(&path);
    let model = if host.demo {
        None
    } else {
        Some(prompt_model(&p.dir, Some(&path), None)?)
    };
    let pair = model
        .as_ref()
        .map(|(p, m)| format!("{p}/{m}"))
        .unwrap_or_else(|| "demo".into());
    let save = |body: &str, state: &str| {
        let revision = rev.checked_add(1).ok_or((409, "Revision overflow"))?;
        let data = format!(
            r#"{{"revision":"{revision}","state":"{state}","text":{},"destination":{},"profile":{},"policy":"{policy}","model":{},"high":"{high}"}}"#,
            json_string(body),
            json_string(destination),
            json_string(&profile),
            json_string(&pair)
        );
        crate::session::write_file_atomic(&file, data.as_bytes())
            .map_err(|_| (500, "Cannot save proposal"))?;
        Ok(data)
    };
    match op {
        "save" if !text.trim().is_empty() && text.len() <= 8000 && !text.contains('\0') => {
            save(text, "review")
        }
        "discard" => save("", "discarded"),
        "run"
            if field("state") == "review"
                && field("text") == text
                && field("profile") == profile
                && field("policy") == policy
                && field("model") == pair
                && field("high") == high =>
        {
            let prompt = format!("Implement reviewed proposal {rev}\n{text}");
            preflight_mentions(host, params, &prompt)
                .map_err(|_| (422, "Check proposal references"))?;
            // Claim before spawn. An uncertain start needs a fresh review.
            save(text, "claimed")?;
            let mut query = params.clone();
            query.remove("provider");
            query.remove("model");
            if let Some((provider, model)) = model {
                query.insert("provider".into(), provider);
                query.insert("model".into(), model);
            }
            submit(host, &query, &prompt)
        }
        _ => Err((
            409,
            "Proposal unavailable, changed or already claimed. Save a new review.",
        )),
    }
}
