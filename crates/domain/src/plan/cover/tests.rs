use super::{CoverRequest, CoverSide, CoverSource, check_cover, may_lend};
use crate::ids::PlannedItemId;
use crate::money::{Currency, Money};
use crate::plan::PlanTier::{Essentials, Flexible, MustPay, SavingToward};
use crate::plan::{PlanError, PlanTier};

fn money(minor_units: i64, code: &str) -> Money {
    Money {
        minor_units,
        currency: Currency::parse(code).unwrap(),
    }
}

fn side(tier: PlanTier, has_minor: i64) -> CoverSide {
    CoverSide {
        tier: Some(tier),
        currency: Currency::parse("USD").unwrap(),
        has_minor,
    }
}

/// 64 dollars from a bucket or a goal, which a person confirmed.
fn from_an_item() -> CoverRequest {
    CoverRequest {
        from: CoverSource::Bucket(PlannedItemId::new()),
        to: PlannedItemId::new(),
        amount: money(64, "USD"),
        confirmed: true,
    }
}

fn from_the_fund() -> CoverRequest {
    CoverRequest {
        from: CoverSource::EmergencyFund,
        ..from_an_item()
    }
}

/// Every source with every target, the emergency fund being the source without a tier.
#[test]
fn sources_follow_the_tiers() {
    let not_a_bucket = Err(PlanError::CoverTargetNotBucket);
    let must_pay = Err(PlanError::CoverFromMustPay);
    let not_allowed = Err(PlanError::CoverNotAllowed);
    let targets = [MustPay, Essentials, Flexible, SavingToward];
    let cases = [
        (Some(MustPay), [must_pay, must_pay, must_pay, not_a_bucket]),
        (
            Some(Essentials),
            [not_allowed, Ok(()), not_allowed, not_a_bucket],
        ),
        (Some(Flexible), [not_allowed, Ok(()), Ok(()), not_a_bucket]),
        (Some(SavingToward), [Ok(()), Ok(()), Ok(()), not_a_bucket]),
        (None, [Ok(()), Ok(()), Ok(()), not_a_bucket]),
    ];
    for (from, answers) in cases {
        for (to, answer) in targets.into_iter().zip(answers) {
            let target = side(to, 64);
            let checked = match from {
                Some(tier) => {
                    assert_eq!(
                        may_lend(tier, to),
                        answer.is_ok(),
                        "the rule: {tier:?} to {to:?}"
                    );
                    check_cover(&from_an_item(), Some(&side(tier, 64)), &target)
                }
                None => check_cover(&from_the_fund(), None, &target),
            };
            assert_eq!(checked, answer, "the check: {from:?} to {to:?}");
        }
    }
}

#[test]
fn income_neither_gives_nor_receives() {
    let income = CoverSide {
        tier: None,
        ..side(Flexible, 64)
    };
    assert_eq!(
        check_cover(&from_an_item(), Some(&income), &side(Flexible, 64)),
        Err(PlanError::CoverNotAllowed)
    );
    assert_eq!(
        check_cover(&from_an_item(), Some(&side(Flexible, 64)), &income),
        Err(PlanError::CoverTargetNotBucket)
    );
}

/// An item that isn't in the month's plan has nothing to give.
#[test]
fn a_source_not_in_the_plan_gives_nothing() {
    assert_eq!(
        check_cover(&from_an_item(), None, &side(Flexible, 64)),
        Err(PlanError::CoverNotAllowed)
    );
}

#[test]
fn saving_toward_and_the_fund_need_confirmation() {
    let unsure = |request| CoverRequest {
        confirmed: false,
        ..request
    };
    let target = side(Flexible, 64);
    assert_eq!(
        check_cover(
            &unsure(from_an_item()),
            Some(&side(SavingToward, 64)),
            &target
        ),
        Err(PlanError::CoverNeedsConfirmation),
        "a goal"
    );
    assert_eq!(
        check_cover(&unsure(from_the_fund()), None, &target),
        Err(PlanError::CoverNeedsConfirmation),
        "the emergency fund"
    );
    assert_eq!(
        check_cover(&unsure(from_an_item()), Some(&side(Flexible, 64)), &target),
        Ok(()),
        "a bucket"
    );
}

#[test]
fn a_cover_is_bounded_by_both_sides() {
    let cases = [
        ("both hold it exactly", 64, 64, Ok(())),
        ("the source has less", 63, 64, Err(PlanError::CoverTooLarge)),
        (
            "the target is over by less",
            64,
            63,
            Err(PlanError::CoverTooLarge),
        ),
    ];
    for (name, has, over, answer) in cases {
        assert_eq!(
            check_cover(
                &from_an_item(),
                Some(&side(Flexible, has)),
                &side(Flexible, over)
            ),
            answer,
            "{name}"
        );
    }
    assert_eq!(
        check_cover(&from_the_fund(), None, &side(Flexible, 63)),
        Err(PlanError::CoverTooLarge),
        "the fund is bounded by what the target is over"
    );
    for nothing in [0, -1] {
        let request = CoverRequest {
            amount: money(nothing, "USD"),
            ..from_an_item()
        };
        assert_eq!(
            check_cover(&request, Some(&side(Flexible, 64)), &side(Flexible, 64)),
            Err(PlanError::InvalidAmount),
            "a cover moves something"
        );
    }
}

#[test]
fn currency_must_match() {
    let euros = CoverSide {
        currency: Currency::parse("EUR").unwrap(),
        ..side(Flexible, 64)
    };
    let dollars = side(Flexible, 64);
    let in_euros = CoverRequest {
        amount: money(64, "EUR"),
        ..from_an_item()
    };
    for (name, request, from, to) in [
        ("the source's", from_an_item(), euros, dollars),
        ("the target's", from_an_item(), dollars, euros),
        ("the amount's", in_euros, dollars, dollars),
    ] {
        assert_eq!(
            check_cover(&request, Some(&from), &to),
            Err(PlanError::CoverCurrencyDiffers),
            "{name}"
        );
    }
}

#[test]
fn an_item_cant_cover_itself() {
    let item = PlannedItemId::new();
    let request = CoverRequest {
        from: CoverSource::Bucket(item),
        to: item,
        ..from_an_item()
    };
    assert_eq!(
        check_cover(&request, Some(&side(Flexible, 64)), &side(Flexible, 64)),
        Err(PlanError::CoverToItself)
    );
}
