//! Whatever writes what a bill comes to first keeps how the item's bills stood, or a commit couldn't
//! tell that an agent left one owed for less (`src/bills/lowered.rs`).

use std::collections::BTreeSet;
use std::path::Path;

/// The tables that say what an item's bills ask, what closes them and what pays them. A transaction
/// takes its links along as it is deleted.
const TABLES: [&str; 10] = [
    "bill_amounts",
    "bill_answers",
    "bill_item_answers",
    "bill_marks",
    "bill_payments",
    "planned_items",
    "planned_item_pauses",
    "planned_item_schedules",
    "planned_item_settlements",
    "planned_item_versions",
];

/// The functions that write one of them and don't call `remember_bills`, with why they needn't.
const NEEDNT: [(&str, &str); 15] = [
    // A new item had no bills.
    ("planned_items.rs", "insert_planned_item"),
    // Each is called by functions of `StoreTx` that do.
    ("bills.rs", "put_answer"),
    ("bills/pauses.rs", "begin"),
    ("bills/settled.rs", "let_go"),
    ("bills/settled.rs", "take_back"),
    ("bills/settled.rs", "write"),
    ("planned_items/versions.rs", "insert"),
    ("settlements.rs", "delete"),
    // They change what the matching knows of a link, and neither its bill nor what it pays.
    ("bills/left_out.rs", "leave_link_out"),
    ("bills/matching.rs", "judge_link_again"),
    ("bills/matching.rs", "judge_links_of_name"),
    ("bills/matching.rs", "set_name_behind_link"),
    ("transactions/write.rs", "replace_splits"),
    ("transactions/write.rs", "set_split_goal"),
    // It answers for the settlements of before an upgrade, as the server starts.
    ("bills/settled.rs", "answer_settlements"),
];

/// The functions of `source` that write one of the tables, each with whether it remembers.
fn writers(source: &str) -> Vec<(String, bool)> {
    let mut found = Vec::new();
    for part in source.split("fn ").skip(1) {
        let name: String = part
            .chars()
            .take_while(|one| one.is_alphanumeric() || *one == '_')
            .collect();
        // A statement broken over lines is found too.
        let words = part.replace(['\\', '"', '(', ')', ','], " ");
        let words: Vec<&str> = words.split_whitespace().collect();
        let is_writer = words.windows(3).any(|three| {
            let table = match three {
                ["INSERT", "INTO", table] | ["DELETE", "FROM", table] => table,
                ["UPDATE", table, "SET"] => table,
                _ => return false,
            };
            TABLES.contains(table) || three == ["DELETE", "FROM", "transactions"]
        });
        if is_writer {
            found.push((name, part.contains("remember_bills")));
        }
    }
    found
}

fn sources(dir: &Path, root: &Path, found: &mut Vec<(String, String)>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            sources(&path, root, found);
        } else if !path.ends_with("tests.rs") {
            let name = path.strip_prefix(root).unwrap().display().to_string();
            found.push((name, std::fs::read_to_string(&path).unwrap()));
        }
    }
}

/// A new one calls `remember_bills` before it writes. It belongs above only if it can't change what
/// a bill comes to, or if all that call it do.
#[test]
fn whatever_writes_what_a_bill_comes_to_remembers_it_first() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    sources(&root, &root, &mut files);
    let forgets = files.iter().flat_map(|(file, source)| {
        let writers = writers(source).into_iter();
        let forgets = writers.filter(|(_, remembers)| !remembers);
        forgets.map(move |(name, _)| (file.clone(), name))
    });
    let forgets: BTreeSet<(String, String)> = forgets.collect();
    let neednt = NEEDNT.map(|(file, name)| (file.to_owned(), name.to_owned()));
    assert_eq!(forgets, BTreeSet::from(neednt));
}
