//! Holds of one shop that could each be the purchase that posted.

use super::exactly_once::{flagged, holding, note, notes};
use super::{account, advance, apply, bound_link, record, transactions, window, world};

const TABLE: &str = "TST* HARBOR TABLE";

/// Two holds at one restaurant are gone and one bill, which either could have posted as, is
/// there: nobody can tell which, whether the holds are of one day or of two.
#[tokio::test]
async fn a_bill_that_two_holds_fit_takes_neither_ones_notes() {
    for (case, second_day) in [("two days", 6), ("one day", 5)] {
        let world = world().await;
        let checking = account(&world).await;
        let link = bound_link(&world, &checking).await;
        let holds = vec![
            record("h1", 5, -10_000, TABLE, true),
            record("h2", second_day, -10_500, TABLE, true),
        ];
        apply(&world, &link, holds, &[], window()).await;
        let all = transactions(&world, checking.id).await;
        let (first, second) = (holding(&all, "h1").id, holding(&all, "h2").id);
        note(&world, first, "with Ann").await;
        note(&world, second, "with Bo").await;
        advance(&world);

        let bill = record("t1", second_day, -11_500, TABLE, false);
        apply(&world, &link, vec![bill], &[], window()).await;

        let all = transactions(&world, checking.id).await;
        let bought = holding(&all, "t1");
        assert_eq!(notes(bought), None, "{case}: a guess gave it a note");
        assert!(flagged(bought), "{case}: nothing asks which hold it was");
        assert_eq!(bought.duplicate_candidates.len(), 2, "{case}");
        assert_eq!(all.len(), 3, "{case}");
    }
}
