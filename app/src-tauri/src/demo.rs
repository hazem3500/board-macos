//! BOARD_DEMO=1: made-up cards for the CI screenshots on a macOS runner (no network, no Keychain, no pairing).
use crate::logic::{Item, Needs, Work};

fn item(id: &str, title: &str, text: &str, asker: &str, project: &str, kind: &str, options: &[&str], recommend: Option<&str>) -> Item {
    Item {
        id: id.into(),
        title: title.into(),
        text: Some(text.into()),
        asker: Some(asker.into()),
        project: Some(project.into()),
        kind: kind.into(),
        options: if options.is_empty() { None } else { Some(options.iter().map(|o| o.to_string()).collect()) },
        recommend: recommend.map(String::from),
    }
}

pub fn needs() -> Needs {
    let items = vec![
        item(
            "demo:1",
            "Merge the Board for Mac release PR?",
            "CI is green and the security review approved the pairing handoff. Merging ships v1.0 to the releases repo.",
            "HackMaster",
            "oz-home",
            "choice",
            &["Not yet", "Merge now"],
            Some("Merge now"),
        ),
        item(
            "demo:2",
            "What should the Quick add shortcut be?",
            "⌥⌘B is free on your Mac today. Reply with another combination if you'd rather.",
            "Deploy-O-Bot",
            "oz-home",
            "text",
            &[],
            None,
        ),
        item("demo:3", "Plan: weekly review on Sunday", "A short plan for the Sunday review ritual.", "Chief of Staff", "personal", "plan", &[], None),
    ];
    Needs { count: items.len(), items }
}

pub fn work() -> Work {
    Work { on: true, manual: false, label: Some("On until Fri 0:00".into()) }
}

fn ago(minutes: i64) -> String {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0) - minutes * 60;
    // RFC 3339 in UTC, enough for the popover's "5m" / "3h".
    let (days, rem) = (t.div_euclid(86_400), t.rem_euclid(86_400));
    let (y, m, d) = civil(days);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

/// Days since 1970-01-01 to a calendar date (Howard Hinnant's algorithm).
fn civil(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

/// The popover's desk: the same cards as `needs()` (with times) plus a Now thread waiting on a reply.
pub fn desk() -> serde_json::Value {
    let times = [4, 38, 190];
    let needs: Vec<serde_json::Value> = needs()
        .items
        .iter()
        .zip(times)
        .map(|(i, t)| {
            let mut v = serde_json::to_value(i).unwrap_or_default();
            v["at"] = ago(t).into();
            v["pr"] = serde_json::Value::Null;
            v
        })
        .collect();
    serde_json::json!({
        "needs": needs,
        "count": needs.len(),
        "now": [{
            "id": "t3:demo-thread", "title": "Fortress: pick the onboarding copy", "label": "Waiting on your reply", "project": "fortress",
            "wait": "reply", "since": ago(22), "active": ago(22), "pr": null, "canReply": true,
            "brief": "Two drafts are ready: the short one fits on one screen, the long one explains backups."
        }]
    })
}

/// The popover's Now section: work in motion and who is on it.
pub fn now() -> serde_json::Value {
    let row = |id: &str, title: &str, project: &str, status: &str, who: &str, bot: bool, t: i64| {
        serde_json::json!({ "id": id, "title": title, "project": project, "area": null, "status": status, "who": who, "bot": bot, "at": ago(t) })
    };
    serde_json::json!({
        "items": [
            row("demo:w1", "Rich menu-bar popover for the Mac app", "oz-board", "doing", "HackMaster", true, 1),
            row("demo:w2", "Nightly backup check for the NAS", "oz-home", "doing", "Deploy-O-Bot", true, 6),
            row("demo:w3", "Ramadan reading plan, week 2", "hifz", "doing", "Master Shifu", true, 14),
            row("demo:w4", "Wealth tracker: import December statements", "wealth-tracker", "review", "Finance Guru", true, 52)
        ],
        "working": 3, "failing": { "count": 0 }, "live": null
    })
}

/// Search over the demo cards, so the screenshot can show results.
pub fn search(q: &str) -> serde_json::Value {
    let q = q.to_lowercase();
    let all = [
        ("demo:s1", "Rich menu-bar popover for the Mac app", "oz-board", "doing", false),
        ("demo:s2", "Board for Mac: answerable notifications", "oz-board", "done", true),
        ("demo:s3", "Merge the Board for Mac release PR?", "oz-home", "needs-you", false),
        ("demo:s4", "Weekly review on Sunday", "personal", "todo", false),
    ];
    let cards: Vec<serde_json::Value> = all
        .iter()
        .filter(|(_, t, p, ..)| q.split_whitespace().all(|w| format!("{t} {p}").to_lowercase().contains(w)))
        .map(|(id, t, p, s, f)| serde_json::json!({ "id": id, "title": t, "project": p, "status": s, "finished": f, "pr": null }))
        .collect();
    serde_json::json!({ "cards": cards })
}
