//! Purchases that a file shows are two though someone merged them (§5.1), those a person entered
//! by hand, and a file that looks like another card's.

use coffer_server::ledger::LedgerError;
use coffer_server::sync::statements::Target;
use jiff::civil::date;

use super::{COFFEE, STORE, TAKE_APART, file, new_card, world};

/// A café and a bakery of the same amount, in a file each.
const CAFE: &str = "2026-11-28,2026-11-29,CAFE,,Bought,12.00,Ada";
const BAKERY: &str = "2026-11-30,2026-12-01,BAKERY,,Bought,12.00,Ada";

#[tokio::test]
async fn a_file_that_lists_both_says_a_merge_was_wrong() {
    let world = world().await;
    let account = world.card(&[CAFE]).await;
    let card = Target::Account(account);
    world.import(&file(&[BAKERY]), &card).await;
    let two = world.purchases(account).await;
    let (cafe, bakery) = (two[0].id, two[1].id);
    world.merge(cafe, bakery).await;
    assert_eq!(world.spent(account).await, 1200);

    let both = file(&[CAFE, BAKERY]);
    let preview = world.preview(&both, Some(&card)).await.unwrap();
    assert_eq!((preview.to_add, preview.merged_but_two), (0, vec![cafe]));
    let done = world.import(&both, &card).await;
    assert_eq!(done.receipt.merged_but_two, [cafe]);

    let merged = world.purchases(account).await;
    let mut records = merged[0].sources.iter();
    let record = records.find(|one| one.fields.posted_on == date(2026, 12, 1));
    let record = record.unwrap().id;
    let ledger = &world.server.ledger;
    let parted = ledger.unmerge(&world.alice, cafe, record, None).await;
    let parted = parted.unwrap().id;
    assert_eq!(world.spent(account).await, 2400);
    let again = world.import(&both, &card).await;
    assert!(again.known && again.receipt.merged_but_two.is_empty());

    // One import lists both: they can't be merged again.
    let refused = ledger.merge(&world.alice, cafe, parted, false).await;
    assert!(
        matches!(refused, Err(LedgerError::Invalid(why)) if !why.contains(TAKE_APART)),
        "both show what the file lists: nothing to take apart"
    );
    assert_eq!(world.spent(account).await, 2400);
}

#[tokio::test]
async fn a_purchase_entered_by_hand_is_asked_about() {
    let world = world().await;
    let account = world.card(&[COFFEE]).await;
    let card = Target::Account(account);
    let entered = world.enter(account, date(2026, 11, 30), -1200).await;
    let done = world.import(&file(&[STORE]), &card).await.receipt;
    assert_eq!((done.new, done.to_check), (1, 1));
    let line = world.purchases(account).await[1].id;
    world.merge(entered, line).await;
    let again = world.import(&file(&[STORE, COFFEE]), &card).await.receipt;
    assert_eq!((again.new, again.already_there, again.to_check), (0, 2, 0));

    // Entered after its line landed, it is asked about there and then.
    let world = self::world().await;
    let account = world.card(&[COFFEE, STORE]).await;
    let line = world.purchases(account).await[1].id;
    let entered = world.enter(account, date(2026, 11, 30), -1200).await;
    let asked = world.one(entered).await;
    assert_eq!(asked.duplicate_candidates, [line]);
    assert!(asked.entered_by_hand);
}

/// A purchase entered at 12.00 and, with its tip, at 14.40, which two files list so: both lines are
/// the one of 14.40, and whether the other is that too stays asked until somebody answers. A later
/// line of 12.00 is asked about besides, as its preview says.
#[tokio::test]
async fn a_merge_keeps_the_question_about_another_purchase_entered_by_hand() {
    let tipped = "2026-11-29,2026-11-30,ACME STORE,Acme,Bought,14.40,Ada";
    for order in [[-1_440, -1_200], [-1_200, -1_440]] {
        let world = world().await;
        let account = world.card(&[COFFEE]).await;
        let card = Target::Account(account);
        let day = date(2026, 11, 30);
        let before = world.enter(account, day, -1_200).await;
        let after = world.enter(account, day, -1_440).await;
        world.import(&file(&[STORE]), &card).await;
        world.import(&file(&[tipped]), &card).await;
        let lines = world.purchases(account).await;
        for amount in order {
            let mut lines = lines.iter();
            let line = lines.find(|one| one.amount_minor == amount).unwrap();
            world.merge(after, line.id).await;
        }

        let two = [world.one(before).await, world.one(after).await];
        assert_eq!(two[1].amount_minor, -1_440, "{order:?}");
        let asked: usize = two.iter().map(|one| one.duplicate_candidates.len()).sum();
        let about = two.iter().flat_map(|one| &one.duplicate_candidates);
        let about_them = about.copied().all(|one| one == before || one == after);
        assert!(asked == 1 && about_them, "{order:?}: nobody asks");

        let kiosk = file(&["2026-11-29,2026-11-30,KIOSK,,Bought,12.00,Ada"]);
        let preview = world.preview(&kiosk, Some(&card)).await.unwrap();
        assert_eq!(preview.to_check, 1, "{order:?}");
        let done = world.import(&kiosk, &card).await.receipt;
        assert_eq!((done.new, done.to_check), (1, 1), "{order:?}");
    }
}

/// The same two, of which the one of 14.40 holds only the line of 12.00 by now. Undoing that file
/// hands it back, and whether the two entered are one stays asked. Shared again, the line is asked
/// about besides.
#[tokio::test]
async fn an_undo_keeps_the_question_between_two_entered_by_hand() {
    let tipped = "2026-11-29,2026-11-30,ACME STORE,Acme,Bought,14.40,Ada";
    for order in [[-1_440, -1_200], [-1_200, -1_440]] {
        let world = world().await;
        let account = world.card(&[COFFEE]).await;
        let card = Target::Account(account);
        let day = date(2026, 11, 30);
        let before = world.enter(account, day, -1_200).await;
        let after = world.enter(account, day, -1_440).await;
        let store = world.import(&file(&[STORE]), &card).await.receipt.id;
        world.import(&file(&[tipped]), &card).await;
        let lines = world.purchases(account).await;
        for amount in order {
            let mut lines = lines.iter();
            let line = lines.find(|one| one.amount_minor == amount).unwrap();
            world.merge(after, line.id).await;
        }
        let kept = world.one(after).await;
        let mut records = kept.sources.iter();
        let own = records.find(|one| one.fields.amount_minor == -1_440);
        world.part(after, own.unwrap().id).await;
        let asked = async || {
            let two = [world.one(before).await, world.one(after).await];
            two[0].duplicate_candidates.contains(&after)
                || two[1].duplicate_candidates.contains(&before)
        };
        assert!(asked().await, "{order:?}: not asked before the undo");

        world.undo(store).await;

        assert!(world.one(after).await.sources.is_empty(), "{order:?}");
        assert!(asked().await, "{order:?}: the undo ends the question");
        let again = world.import(&file(&[STORE]), &card).await.receipt;
        assert_eq!((again.new, again.to_check), (1, 1), "{order:?}");
        assert!(asked().await, "{order:?}: sharing it again ends it");
    }
}

/// 45.00 at a café became 54.00 at a café bar: nothing says that the two are one, so nothing asks,
/// but the person is told that the file no longer has the first.
#[tokio::test]
async fn a_purchase_that_the_file_no_longer_has_is_told() {
    let world = world().await;
    let old = "2026-11-29,2026-11-30,CAFE,,Bought,45.00,Ada";
    let new = file(&["2026-11-29,2026-11-30,CAFE BAR,,Bought,54.00,Ada"]);
    let card = world.card(&[old]).await;
    let into = Target::Account(card);
    let old = world.purchases(card).await[0].id;
    let preview = world.preview(&new, Some(&into)).await.unwrap();
    assert_eq!((preview.to_add, preview.to_check), (1, 0));
    assert_eq!(preview.not_listed.count, 1);
    assert_eq!(preview.not_listed.purchases, [old]);

    // It only tells: nothing is asked, merged or removed.
    let done = world.import(&new, &into).await.receipt;
    assert_eq!(done.not_listed, preview.not_listed);
    let both = world.purchases(card).await;
    assert!(both.iter().all(|one| one.flags.is_empty()));
    assert_eq!(world.spent(card).await, 9_900);

    // Once the person merges the two, the file has all there is.
    let bar = both.iter().find(|one| one.id != old).unwrap().id;
    world.merge(old, bar).await;
    assert_eq!(world.spent(card).await, 5_400);
    let again = world.import(&new, &into).await;
    assert!(again.known);
    assert_eq!(again.receipt.not_listed.count, 0);
}

/// Which purchases of earlier statements a file is said not to list: those between its first and
/// last days, and on one of these days only beside a line that it adds.
#[tokio::test]
async fn ordinary_files_raise_no_false_alarm_at_their_edges() {
    let first = "2026-11-02,2026-11-03,FIRST,,Bought,1.00,Ada";
    let middle = "2026-11-15,2026-11-16,MIDDLE,,Bought,2.00,Ada";
    let last = "2026-11-29,2026-11-30,LAST,,Bought,3.00,Ada";
    let evening = "2026-11-29,2026-11-30,EVENING,,Bought,4.00,Ada";
    let december = "2026-12-01,2026-12-02,DECEMBER,,Bought,5.00,Ada";
    let late = "2026-11-30,2026-12-02,LATE,,Bought,6.00,Ada";
    let october = "2026-10-31,2026-11-03,OCTOBER,,Bought,7.00,Ada";
    let cases: [(&str, &[&str], &[&str], u32); 6] = [
        (
            "all of it again",
            &[first, middle, last],
            &[first, middle, last, evening],
            0,
        ),
        (
            "one in the middle is gone",
            &[first, middle, last],
            &[first, last],
            1,
        ),
        (
            "exported before the evening",
            &[first, last, evening],
            &[first, last],
            0,
        ),
        (
            "by the day made, the next month there",
            &[december],
            &[first, late],
            0,
        ),
        (
            "by the day made, the last month there",
            &[october],
            &[first, late],
            0,
        ),
        (
            "on its last day, beside a new line",
            &[first, last],
            &[first, evening],
            1,
        ),
    ];
    for (case, there, rows, expected) in cases {
        let world = world().await;
        let card = world.card(there).await;
        let into = Target::Account(card);
        let text = file(rows);
        let preview = world.preview(&text, Some(&into)).await.unwrap();
        assert_eq!(preview.not_listed.count, expected, "{case}");
        let done = world.import(&text, &into).await.receipt;
        assert_eq!(done.not_listed, preview.not_listed, "{case}");

        // What a later statement brings was not there, so this receipt goes on saying the same.
        let more = file(&["2026-11-10,2026-11-11,LATER,,Bought,9.00,Ada"]);
        world.import(&more, &into).await;
        let again = world.import(&text, &into).await.receipt;
        assert_eq!(again.not_listed, done.not_listed, "{case}");
    }
}

/// What a case is, the lines there, those of the file, and how many purchases it doesn't list.
type Edge<'a> = (&'a str, &'a [&'a str], &'a [&'a str], u32);

/// The preview and the receipt tell of as many as `expected`, and that is all they do.
async fn tells_of((case, there, rows, expected): Edge<'_>) {
    let world = world().await;
    let card = world.card(there).await;
    let into = Target::Account(card);
    let text = file(rows);
    let preview = world.preview(&text, Some(&into)).await.unwrap();
    assert_eq!(preview.not_listed.count, expected, "{case}");
    let before = world.spent(card).await;
    let done = world.import(&text, &into).await.receipt;
    assert_eq!(done.not_listed, preview.not_listed, "{case}");
    let all = world.purchases(card).await;
    assert!(all.iter().all(|one| one.flags.is_empty()), "{case}");
    let new = usize::try_from(done.new).unwrap();
    assert_eq!(all.len(), there.len() + new, "{case}");
    assert!(done.new == 0 || world.spent(card).await != before, "{case}");
}

/// 45.00 at a café became 54.00 at a café bar and cleared on another day than before, outside the
/// file's days. Only a line that the file adds, made the same day in the same direction, cleared
/// at most 4 days apart and sharing a word of 3 letters, says that the first is gone.
#[tokio::test]
async fn a_purchase_just_outside_the_files_days_is_told_beside_a_new_line() {
    let taxi = "2026-11-27,2026-11-28,TAXI,,Bought,8.00,Ada";
    let old = "2026-11-29,2026-11-30,CAFE,,Bought,45.00,Ada";
    let new = "2026-11-29,2026-11-29,CAFE BAR,,Bought,54.00,Ada";
    let cases: [Edge<'_>; 8] = [
        (
            "cleared after the file's days",
            &[taxi, old],
            &[taxi, new],
            1,
        ),
        (
            "cleared before them",
            &["2026-11-25,2026-11-26,CAFE,,Bought,45.00,Ada"],
            &["2026-11-25,2026-11-28,CAFE BAR,,Bought,54.00,Ada", taxi],
            1,
        ),
        (
            "4 days apart",
            &["2026-11-29,2026-12-03,CAFE,,Bought,45.00,Ada"],
            &[taxi, new],
            1,
        ),
        (
            "5 days apart",
            &["2026-11-29,2026-12-04,CAFE,,Bought,45.00,Ada"],
            &[taxi, new],
            0,
        ),
        ("the file adds nothing", &[taxi, old], &[taxi], 0),
        (
            "what it adds was there that day",
            &[taxi, old, new],
            &[taxi, new],
            0,
        ),
        (
            "what it adds was made another day",
            &[taxi, old],
            &[taxi, "2026-11-28,2026-11-29,CAFE BAR,,Bought,54.00,Ada"],
            0,
        ),
        (
            "what it adds is money back",
            &[taxi, old],
            &[taxi, "2026-11-29,2026-11-29,CAFE BAR,,Returned,-54.00,Ada"],
            0,
        ),
    ];
    for case in cases {
        tells_of(case).await;
    }
}

/// 45.00 at a café cleared on the last day of a month. The next month's file adds a purchase of
/// the same day: it may be what the first became only if they share a word of 3 letters, or if
/// their descriptions are the same.
#[tokio::test]
async fn at_a_months_end_only_a_purchase_that_shares_a_name_is_told() {
    let taxi = "2026-11-27,2026-11-28,TAXI,,Bought,8.00,Ada";
    let old = "2026-11-29,2026-11-30,CAFE,,Bought,45.00,Ada";
    let clothes = "2026-11-29,2026-11-30,H&M,,Bought,12.00,Ada";
    let cases: [Edge<'_>; 9] = [
        (
            "the same description without a word of 3 letters",
            &[taxi, clothes],
            &["2026-11-29,2026-12-01,H&M,,Bought,14.00,Ada"],
            1,
        ),
        (
            "the same but for its spaces",
            &[taxi, "2026-11-29,2026-11-30,H  M 24,,Bought,12.00,Ada"],
            &["2026-11-29,2026-12-01,H M 24,,Bought,14.00,Ada"],
            1,
        ),
        (
            "another description without a word of 3 letters",
            &[taxi, clothes],
            &["2026-11-29,2026-12-01,H&M 24,,Bought,14.00,Ada"],
            0,
        ),
        (
            "two of one day that cleared in two months",
            &[taxi, old],
            &["2026-11-29,2026-12-01,BAKERY,,Bought,6.00,Ada"],
            0,
        ),
        (
            "the shared word is only another line's of the file",
            &[taxi, old],
            &[
                "2026-11-29,2026-12-01,BAKERY,,Bought,6.00,Ada",
                "2026-11-30,2026-12-01,CAFE,,Bought,7.00,Ada",
            ],
            0,
        ),
        (
            "the shared word is of 2 letters",
            &[taxi, "2026-11-29,2026-11-30,LE CAFE,,Bought,45.00,Ada"],
            &["2026-11-29,2026-12-01,LE FOURNIL,,Bought,6.00,Ada"],
            0,
        ),
        (
            "the shared letters are part of a word",
            &[taxi, old],
            &["2026-11-29,2026-12-01,CAFETERIA,,Bought,6.00,Ada"],
            0,
        ),
        (
            "the shared word is in another case",
            &[taxi, old],
            &["2026-11-29,2026-12-01,Café-Bar 12,,Bought,54.00,Ada"],
            1,
        ),
        // Coffer can't tell these from a correction, so it says so.
        (
            "two of one shop and day that cleared in two months",
            &[taxi, old],
            &["2026-11-29,2026-12-01,CAFE,,Bought,6.00,Ada"],
            1,
        ),
    ];
    for case in cases {
        tells_of(case).await;
    }
}

#[tokio::test]
async fn a_file_of_another_card_is_hinted_at() {
    let world = world().await;
    let account = world.card(&[STORE]).await;
    let other = file(&["2026-11-20,2026-11-30,TAXI,,Bought,80.00,Bea"]);
    let hinted = world.preview(&other, None).await.unwrap();
    assert_eq!(
        (hinted.account, hinted.looks_like_another),
        (Some(account), true)
    );
    let new = world.preview(&other, Some(&new_card())).await.unwrap();
    assert!(!new.looks_like_another);
}
