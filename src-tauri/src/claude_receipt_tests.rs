use super::*;
use serde_json::json;

fn write(rows: Vec<serde_json::Value>) -> PathBuf {
    let path = std::env::temp_dir().join(format!("kanban-claude-receipt-{}.jsonl", uuid::Uuid::new_v4()));
    let text = rows.into_iter().map(|r| format!("{r}\n")).collect::<String>();
    std::fs::write(&path, text).unwrap();
    path
}

fn window() -> (DateTime<FixedOffset>, DateTime<FixedOffset>) {
    (
        DateTime::parse_from_rfc3339("2026-12-10T07:24:05Z").unwrap(),
        DateTime::parse_from_rfc3339("2026-12-10T07:25:00Z").unwrap(),
    )
}

fn user(time: &str, content: serde_json::Value) -> serde_json::Value {
    json!({"type":"user","timestamp":time,"message":{"role":"user","content":content}})
}

#[test]
fn exact_message_inside_the_window_is_a_receipt() {
    let path = write(vec![
        json!({"type":"mode","mode":"normal"}),
        user("2026-12-10T07:24:10.000Z", json!("检查登录")),
    ]);
    let (after, before) = window();
    assert_eq!(
        read_receipt(&path, "检查登录", after, before).as_deref(),
        Some("2026-12-10T07:24:10+00:00")
    );
    std::fs::remove_file(path).unwrap();
}

#[test]
fn block_content_matches_the_same_prompt() {
    let path = write(vec![user(
        "2026-12-10T07:24:10.000Z",
        json!([{"type":"text","text":"fix "},{"type":"text","text":"login"}]),
    )]);
    let (after, before) = window();
    assert!(read_receipt(&path, "fix login", after, before).is_some());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn messages_outside_the_window_are_not_evidence() {
    let path = write(vec![user("2026-12-10T07:00:00.000Z", json!("old"))]);
    let (after, before) = window();
    assert!(read_receipt(&path, "old", after, before).is_none());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn duplicate_matches_are_ambiguous() {
    let path = write(vec![
        user("2026-12-10T07:24:10.000Z", json!("same")),
        user("2026-12-10T07:24:20.000Z", json!("same")),
    ]);
    let (after, before) = window();
    assert!(read_receipt(&path, "same", after, before).is_none());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn sidechain_and_partial_lines_are_ignored() {
    let path = std::env::temp_dir().join(format!("kanban-claude-receipt-{}.jsonl", uuid::Uuid::new_v4()));
    std::fs::write(
        &path,
        concat!(
            "{\"type\":\"user\",\"isSidechain\":true,\"timestamp\":\"2026-12-10T07:24:10Z\",\"message\":{\"role\":\"user\",\"content\":\"same\"}}\n",
            "{\"type\":\"user\",\"timestamp\":\"2026-12-10T07:24:11Z\",\"message\":{\"role\":\"user\",\"content\":\"same\"}}\n",
            "{\"type\":\"user\",\"timestamp\":\"2026-12-10T07:24:12Z\",\"mess"
        ),
    )
    .unwrap();
    let (after, before) = window();
    assert!(read_receipt(&path, "same", after, before).is_some());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn session_file_is_found_by_uuid_across_project_directories() {
    let root = std::env::temp_dir().join(format!("kanban-claude-projects-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(root.join("G--herdr-kanban")).unwrap();
    std::fs::create_dir_all(root.join("C--other")).unwrap();
    let id = "11111111-2222-4333-8444-555555555555";
    std::fs::write(root.join("C--other").join(format!("{id}.jsonl")), "").unwrap();
    assert_eq!(
        find_session(&root, id).unwrap(),
        root.join("C--other").join(format!("{id}.jsonl"))
    );
    std::fs::remove_dir_all(root).unwrap();
}
