//! Who bought a purchase: the store's one SQL expression says what the domain's rules say, on
//! generated purchases, links and holders, wherever it is read.

#![expect(
    clippy::unwrap_used,
    reason = "integration test: helpers outside #[test] functions panic to fail the test"
)]

use std::collections::{BTreeMap, BTreeSet};

use coffer_domain::accounts::{AccountKind, AccountName, BelongsTo, LiquidityClass};
use coffer_domain::buyers::{
    Assigned, BuyerIs, BuyerLinks, BuyerScope, HolderHistory, Person, PersonFrom, person_shown,
};
use coffer_domain::identity::{DisplayName, Role, Username};
use coffer_domain::ids::{AccountId, BuyerLinkId, CategoryId, MemberId, RuleId, TransactionId};
use coffer_domain::money::Currency;
use coffer_domain::policy::AccountScope;
use coffer_domain::spending::SpendingPerson;
use coffer_domain::transactions::{
    Buyer, CategoryGroupName, CategoryKind, CategoryName, Description, SplitInput,
    TransactionOrigin,
};
use coffer_store::{
    AssigneeChange, AssigneeFilter, Attribution, BuyerLinkRecord, NewAccount, NewCategory,
    NewCategoryGroup, NewMember, NewTransaction, PageRequest, SpendingFilter, Store,
    TransactionFilter, TransactionRecord, UserFieldChanges,
};
use jiff::civil::{Date, date};
use tempfile::TempDir;

use super::plan::at;

/// Repeatable choices, by xorshift.
struct Dice(u64);

impl Dice {
    fn below(&mut self, most: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % u64::try_from(most).unwrap()).unwrap()
    }
}

const NAMES: [&str; 4] = ["ADA B", "CLEO", "ZO\u{cb}  D", "1234"];

/// The same names in other spellings.
const RESPELLED: [&str; 4] = ["Ada  b", "cleo", "zoe\u{308} d", "1234"];

/// The day it was made, if known, and the day it posted, around two handovers.
const DAYS: [(Option<Date>, Date); 4] = [
    (None, date(2026, 2, 28)),
    (Some(date(2026, 2, 28)), date(2026, 3, 2)),
    (Some(date(2026, 3, 1)), date(2026, 3, 4)),
    (None, date(2026, 6, 15)),
];

struct World {
    _dir: TempDir,
    store: Store,
    accounts: Vec<AccountId>,
    members: Vec<MemberId>,
    category: CategoryId,
}

fn name(text: &str) -> Buyer {
    Buyer::parse(text).unwrap()
}

fn by(member: MemberId, rule: bool) -> Attribution {
    Attribution {
        member: Some(member),
        agent: None,
        system: None,
        rule: rule.then(RuleId::new),
        at: at(1),
    }
}

async fn world() -> World {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("coffer.db")).await.unwrap();
    let mut tx = store.begin().await.unwrap();
    let mut accounts = Vec::new();
    for label in ["Card", "Wallet"] {
        let account = tx
            .insert_account(NewAccount {
                id: AccountId::new(),
                name: AccountName::parse(label).unwrap(),
                kind: AccountKind::Checking,
                currency: Currency::parse("USD").unwrap(),
                liquidity: LiquidityClass::Cash,
                liquidity_overridden: false,
                include_in_net_worth: true,
                include_in_forecast: true,
                created_at: at(0),
                belongs_to: BelongsTo::Household,
                belongs_to_overridden: false,
                beneficiary: None,
            })
            .await
            .unwrap();
        accounts.push(account.id);
    }
    let mut members = Vec::new();
    for (username, display) in [("ada", "Ada"), ("bea", "Bea"), ("dan", "Dan")] {
        let member = tx
            .insert_member(NewMember {
                id: MemberId::new(),
                username: Username::parse(username).unwrap(),
                display_name: DisplayName::parse(display).unwrap(),
                role: Role::Member,
                created_at: at(0),
            })
            .await
            .unwrap();
        members.push(member.id);
    }
    let group = tx
        .insert_category_group(NewCategoryGroup {
            name: CategoryGroupName::parse("Home").unwrap(),
            position: None,
            created_at: at(0),
        })
        .await
        .unwrap();
    let category = tx
        .insert_category(NewCategory {
            group: group.id,
            name: CategoryName::parse("Food").unwrap(),
            kind: CategoryKind::Expense,
            position: None,
            created_at: at(0),
        })
        .await
        .unwrap();
    tx.commit().await.unwrap();
    World {
        _dir: dir,
        store,
        accounts,
        members,
        category: category.id,
    }
}

impl World {
    /// Every way a purchase is assigned, on every account and day, with every name or none; half
    /// of them filed.
    async fn purchases(&self) {
        let ada = self.members[0];
        let mut tx = self.store.begin().await.unwrap();
        let mut minor_units = 0;
        for account in &self.accounts {
            for (transacted_on, posted_on) in DAYS {
                for buyer in [None, Some(0), Some(1), Some(2), Some(3)] {
                    for assigned in [
                        None,
                        Some((Some(ada), false)),
                        Some((None, false)),
                        Some((Some(ada), true)),
                    ] {
                        minor_units -= 1;
                        let record = tx
                            .insert_transaction(NewTransaction {
                                origin: TransactionOrigin::Imported,
                                account: *account,
                                posted_on,
                                transacted_on,
                                pending: false,
                                amount_minor: minor_units,
                                currency: Currency::parse("USD").unwrap(),
                                raw_description: Description::parse("SHOP").unwrap(),
                                imported_payee: None,
                                memo: None,
                                buyer: buyer.map(|index: usize| name(NAMES[index])),
                                notes: None,
                                created_at: at(0),
                            })
                            .await
                            .unwrap();
                        if let Some((member, rule)) = assigned {
                            let changes = UserFieldChanges {
                                assignee: Some(AssigneeChange {
                                    member,
                                    by: by(self.members[1], rule),
                                }),
                                ..UserFieldChanges::new(at(1))
                            };
                            tx.update_user_fields(record.id, changes).await.unwrap();
                        }
                        if minor_units % 2 == 0 {
                            let split = SplitInput {
                                category: self.category,
                                minor_units,
                                goal: None,
                            };
                            let filed = by(self.members[1], false);
                            tx.replace_splits(record.id, &[split], filed).await.unwrap();
                        }
                    }
                }
            }
        }
        tx.commit().await.unwrap();
    }

    /// Other answers and holders than before, as the dice say, and what the domain makes of them.
    async fn say(&self, dice: &mut Dice) -> (BuyerLinks, Vec<HolderHistory>) {
        let mut tx = self.store.begin().await.unwrap();
        let mut links = BuyerLinks::default();
        let scopes = self.accounts.iter().copied().map(BuyerScope::Account);
        for scope in scopes.chain([BuyerScope::Household]) {
            for text in RESPELLED {
                let buyer = name(text);
                if !scope.takes(&buyer) {
                    continue;
                }
                let before = tx.buyer_link(scope, &buyer).await.unwrap();
                let is = match dice.below(6) {
                    0 => BuyerIs::NotAMember,
                    one @ 1..=3 => BuyerIs::Member(self.members[one - 1]),
                    _ => {
                        if let Some(before) = before {
                            tx.delete_buyer_link(before.id).await.unwrap();
                        }
                        continue;
                    }
                };
                links.say(scope, buyer.key(), is);
                let link = BuyerLinkRecord {
                    id: before.map_or_else(BuyerLinkId::new, |before| before.id),
                    scope,
                    buyer: buyer.clone(),
                    is,
                    set_by_member: self.members[0],
                    set_by_agent: None,
                    set_at: at(2),
                };
                tx.put_buyer_link(&link).await.unwrap();
                let read = tx.buyer_link(scope, &buyer).await.unwrap();
                assert!(read == Some(link), "a link reads back as written");
            }
        }
        let mut holders = Vec::new();
        for account in &self.accounts {
            let mut some = || -> BTreeSet<MemberId> {
                let held = self.members.iter().filter(|_| dice.below(3) == 0);
                held.copied().collect()
            };
            let mut history = HolderHistory::always(some());
            for from in [date(2026, 3, 1), date(2026, 6, 1)] {
                history = history.handed_over(from, some()).unwrap();
            }
            tx.replace_account_holders(*account, &history)
                .await
                .unwrap();
            let read = tx.account_holders(*account).await.unwrap();
            assert!(read == history, "a history reads back as written");
            holders.push(history);
        }
        tx.commit().await.unwrap();
        (links, holders)
    }

    fn filter(assignee: Option<AssigneeFilter>) -> TransactionFilter {
        TransactionFilter {
            scope: AccountScope::All,
            accounts: Vec::new(),
            from: None,
            to: None,
            review: None,
            assignee,
            categories: Vec::new(),
            uncategorized: false,
            unmatched_transfer: false,
            rule: None,
            pending: None,
            flag: None,
            min_minor: None,
            max_minor: None,
            text: None,
        }
    }

    async fn listed(&self, assignee: Option<AssigneeFilter>) -> Vec<TransactionRecord> {
        let mut page = PageRequest {
            after: None,
            limit: 200,
        };
        let mut all = Vec::new();
        loop {
            let found = self
                .store
                .list_transactions(&Self::filter(assignee), &page)
                .await
                .unwrap();
            all.extend(found.items);
            match found.next {
                Some(next) => page.after = Some(next),
                None => return all,
            }
        }
    }
}

/// The stored assignee as the domain reads it.
fn assigned(record: &TransactionRecord) -> Assigned {
    match (&record.assigned, record.assignee) {
        (Some(by), Some(member)) if by.rule.is_some() => Assigned::ByRule(member),
        (None, None) => Assigned::Open,
        (_, member) => Assigned::Set(member),
    }
}

/// What the domain says of `record`.
fn expected(
    world: &World,
    links: &BuyerLinks,
    holders: &[HolderHistory],
    record: &TransactionRecord,
) -> Person {
    let key = record.buyer.as_ref().map(Buyer::key);
    let on = world.accounts.iter().position(|id| *id == record.account);
    let day = record.transacted_on.unwrap_or(record.posted_on);
    person_shown(
        assigned(record),
        links.of(record.account, key.as_deref()),
        || holders[on.unwrap()].sole(day),
    )
}

#[tokio::test]
async fn every_reader_says_who_bought_as_the_domain_does() {
    let world = world().await;
    world.purchases().await;
    let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
    let mut seen = BTreeSet::new();
    for round in 0..20 {
        let (links, holders) = world.say(&mut dice).await;
        let all = world.listed(None).await;
        assert_eq!(all.len(), 160);
        let mut shown: BTreeMap<Option<MemberId>, BTreeSet<TransactionId>> = BTreeMap::new();
        for record in &all {
            let person = expected(&world, &links, &holders, record);
            assert!(record.person == person, "round {round}: the listing");
            seen.insert((person.from.map(PersonFrom::as_str), person.member.is_some()));
            shown.entry(person.member).or_default().insert(record.id);
        }
        for member in world.members.iter().copied().map(Some).chain([None]) {
            let theirs = shown.remove(&member).unwrap_or_default();
            let filter = member.map_or(AssigneeFilter::Unassigned, AssigneeFilter::Member);
            let listed = world.listed(Some(filter)).await;
            let listed: BTreeSet<TransactionId> = listed.iter().map(|one| one.id).collect();
            assert!(listed == theirs, "round {round}: the filter");
            let asked = World::filter(Some(filter));
            let counted = world.store.count_transactions(&asked).await.unwrap();
            let counted = usize::try_from(counted).unwrap();
            assert!(counted == theirs.len(), "round {round}: the count");
            check_spending(&world, round, &all, &theirs, filter).await;
        }
    }
    // Every way of the table came up: nobody by a choice, by a name and by nothing too.
    assert_eq!(seen.len(), 7);
}

/// Spending narrowed to `filter` is that of `theirs`, in the filed and the unfiled part, and each
/// split says whose it is.
async fn check_spending(
    world: &World,
    round: usize,
    all: &[TransactionRecord],
    theirs: &BTreeSet<TransactionId>,
    filter: AssigneeFilter,
) {
    let narrowed = SpendingFilter {
        assignee: Some(filter),
        ..SpendingFilter::default()
    };
    let (from, to) = (date(2026, 1, 1), date(2027, 1, 1));
    let data = world.store.spending_data(from, to, narrowed).await.unwrap();
    let of = |filed: bool| {
        all.iter()
            .filter(move |one| theirs.contains(&one.id) && one.splits.is_empty() != filed)
    };
    let filed: BTreeSet<TransactionId> = of(true).map(|one| one.id).collect();
    let spent: BTreeSet<TransactionId> = data.splits.iter().map(|one| one.transaction).collect();
    assert!(spent == filed, "round {round}: spending");
    let unfiled: i64 = of(false).map(|one| -one.amount_minor).sum();
    let left: i64 = data.uncategorized.iter().map(|row| row.out_minor).sum();
    assert!(left == unfiled, "round {round}: spending not filed");
    for split in &data.splits {
        let record = all.iter().find(|one| one.id == split.transaction).unwrap();
        let as_listed = match &split.person {
            SpendingPerson::Member(member, _) => record.person.member == Some(*member),
            SpendingPerson::NotAMember(_, text) => {
                record.person.member.is_none()
                    && record.person.from == Some(PersonFrom::Buyer)
                    && record.buyer.as_ref().map(Buyer::key) == Some(name(text).key())
            }
            SpendingPerson::Nobody => {
                record.person.member.is_none() && record.person.from != Some(PersonFrom::Buyer)
            }
        };
        assert!(as_listed, "round {round}: whose spending it is");
    }
}

#[tokio::test]
async fn the_household_takes_no_name_with_a_digit_and_one_answer_per_name() {
    let world = world().await;
    let link = |scope, text| BuyerLinkRecord {
        id: BuyerLinkId::new(),
        scope,
        buyer: name(text),
        is: BuyerIs::NotAMember,
        set_by_member: world.members[0],
        set_by_agent: None,
        set_at: at(2),
    };
    let account = BuyerScope::Account(world.accounts[0]);
    let mut tx = world.store.begin().await.unwrap();
    let digits = link(BuyerScope::Household, "1234");
    assert!(tx.put_buyer_link(&digits).await.is_err());
    for scope in [BuyerScope::Household, account] {
        tx.put_buyer_link(&link(scope, "ADA B")).await.unwrap();
        assert!(tx.put_buyer_link(&link(scope, "Ada b")).await.is_err());
    }
}
