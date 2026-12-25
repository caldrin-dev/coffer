//! The banks' names for buyers and what was said of them, narrowed to the accounts a reader sees
//! before anything is grouped or counted; the answers members took back; and who said whose an
//! account is.

use std::collections::BTreeSet;
use std::fmt;

use coffer_domain::buyers::{BuyerIs, BuyerScope, HolderHistory, MemberNamed};
use coffer_domain::ids::{AccountId, MemberId, TransactionId};
use coffer_domain::policy::AccountScope;
use coffer_domain::transactions::Buyer;
use jiff::Timestamp;
use sqlx::sqlite::SqliteRow;
use sqlx::{QueryBuilder, Row as _, Sqlite, SqliteConnection};

use super::{BuyerLinkRecord, buyer, link_from_row};
use crate::convert::{corrupt, parsed, parsed_opt, text, time};
use crate::transactions::push_in;
use crate::{SaidBy, Store, StoreError, StoreTx};

/// A name on purchases of one account.
#[derive(Clone, PartialEq, Eq)]
pub struct SeenBuyer {
    pub account: AccountId,
    /// [`Buyer::key`].
    pub key: String,
    /// One of its spellings there, always the same one.
    pub buyer: Buyer,
    pub purchases: u64,
}

/// Without the name: a key is the bank's name in lowercase.
impl fmt::Debug for SeenBuyer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SeenBuyer")
            .field("account", &self.account)
            .field("purchases", &self.purchases)
            .finish_non_exhaustive()
    }
}

/// An answer a member took back.
#[derive(Clone, PartialEq, Eq)]
pub struct TakenBack {
    pub scope: BuyerScope,
    pub key: String,
    pub is: BuyerIs,
}

/// Without the name, as [`SeenBuyer`].
impl fmt::Debug for TakenBack {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TakenBack")
            .field("scope", &self.scope)
            .field("is", &self.is)
            .finish_non_exhaustive()
    }
}

/// The place an id was found to be of ([`StoreTx::find_buyer`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FoundBuyer {
    pub scope: BuyerScope,
    /// The spelling the listing has.
    pub buyer: Buyer,
    /// Whether the name is on a purchase the reader sees there. If not, only an answer is left.
    pub is_on_purchases: bool,
}

/// The names a reader sees, and all that was said of them. For one that sees no account it is
/// empty, the members and the key included.
#[derive(Clone, Default, PartialEq, Eq)]
pub struct BuyerNames {
    /// By account and key.
    pub seen: Vec<SeenBuyer>,
    /// Those for the accounts the reader sees, and the household's. What was said for the household
    /// of a name on none of these purchases is left out unless the reader sees every account: that
    /// it was said would tell of the others.
    pub links: Vec<BuyerLinkRecord>,
    /// Those of the names seen, for the same accounts and the household; all of them for a reader
    /// that sees every account.
    pub taken_back: Vec<TakenBack>,
    /// Every member, disabled ones included.
    pub members: Vec<MemberNamed>,
    /// What the names' ids are made with.
    pub id_key: [u8; 32],
}

/// Counts alone: the rest holds names and the key.
impl fmt::Debug for BuyerNames {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("BuyerNames")
            .field("seen", &self.seen.len())
            .field("links", &self.links.len())
            .finish_non_exhaustive()
    }
}

/// Whose an account is, and who said so last.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AccountHolding {
    pub history: HolderHistory,
    /// `None` while nobody said anything.
    pub said: Option<(SaidBy, Timestamp)>,
}

async fn all(
    conn: &mut SqliteConnection,
    query: &mut QueryBuilder<Sqlite>,
) -> Result<Vec<SqliteRow>, StoreError> {
    let rows = query.build().fetch_all(conn).await;
    rows.map_err(StoreError::from_sqlx)
}

/// Narrows a query of purchases, or of what was said for single accounts, to `scope`.
fn narrow(query: &mut QueryBuilder<Sqlite>, scope: &AccountScope) {
    if let AccountScope::Only(ids) = scope {
        push_in(query, "account_id", ids);
    }
}

/// Whether `scope` has no account, so that no name is anyone's to see.
fn is_nothing(scope: &AccountScope) -> bool {
    matches!(scope, AccountScope::Only(ids) if ids.is_empty())
}

/// The names on the purchases of `scope`, counted.
fn seen_query(start: &str, scope: &AccountScope) -> QueryBuilder<Sqlite> {
    let mut query = QueryBuilder::new(start);
    query.push(
        "SELECT account_id, buyer_key, MIN(buyer) AS buyer, COUNT(*) AS purchases \
         FROM transactions WHERE buyer_key IS NOT NULL",
    );
    narrow(&mut query, scope);
    query.push(" GROUP BY account_id, buyer_key ORDER BY account_id, buyer_key");
    query
}

/// What was said for the accounts of `scope`, and for the household of the names `keys`, a JSON
/// array.
fn links_query(start: &str, scope: &AccountScope, keys: &str) -> QueryBuilder<Sqlite> {
    const LINKS: &str = "SELECT id, account_id, buyer, member_id, set_by_member, set_by_agent, \
                         set_at FROM buyer_links";
    let mut query = QueryBuilder::new(start);
    query.push(LINKS);
    if let AccountScope::Only(ids) = scope {
        query.push(" WHERE account_id IS NOT NULL");
        push_in(&mut query, "account_id", ids);
        query.push(" UNION ALL ").push(LINKS);
        query.push(" WHERE account_id IS NULL AND buyer_key IN (SELECT value FROM json_each(");
        query.push_bind(keys.to_owned()).push("))");
    }
    query
}

/// What members took back of the names `keys`, for the accounts of `scope` and the household.
fn taken_back_query(start: &str, scope: &AccountScope, keys: &str) -> QueryBuilder<Sqlite> {
    let mut query = QueryBuilder::new(start);
    query.push("SELECT buyer_key, account_id, member_id FROM buyer_answers_taken_back");
    if let AccountScope::Only(ids) = scope {
        query.push(" WHERE buyer_key IN (SELECT value FROM json_each(");
        query.push_bind(keys.to_owned()).push("))");
        // As the index has it, with '' for the household.
        let mut places: Vec<String> = ids.iter().map(ToString::to_string).collect();
        places.push(String::new());
        push_in(&mut query, "ifnull(account_id, '')", &places);
    }
    query
}

/// Each name on the purchases of `scope` once an account, neither counted nor spelled.
fn places_query(start: &str, scope: &AccountScope) -> QueryBuilder<Sqlite> {
    let mut query = QueryBuilder::new(start);
    query.push(
        "SELECT DISTINCT account_id, buyer_key FROM transactions WHERE buyer_key IS NOT NULL",
    );
    narrow(&mut query, scope);
    query
}

fn scope_of(row: &SqliteRow) -> Result<BuyerScope, StoreError> {
    let account: Option<AccountId> = parsed_opt(row, "account_id")?;
    Ok(account.map_or(BuyerScope::Household, BuyerScope::Account))
}

/// What the ids of names are made with.
async fn id_key(conn: &mut SqliteConnection) -> Result<[u8; 32], StoreError> {
    let key: Vec<u8> = sqlx::query_scalar("SELECT key FROM buyer_id_key WHERE id = 1")
        .fetch_one(conn)
        .await
        .map_err(StoreError::from_sqlx)?;
    key.try_into()
        .map_err(|_| corrupt("the key of the names' ids isn't 32 bytes"))
}

pub(crate) async fn read_names(
    conn: &mut SqliteConnection,
    scope: &AccountScope,
) -> Result<BuyerNames, StoreError> {
    if is_nothing(scope) {
        return Ok(BuyerNames::default());
    }
    let rows = all(conn, &mut seen_query("", scope)).await?;
    let seen = rows.iter().map(|row| {
        let purchases: i64 = row.try_get("purchases").map_err(StoreError::backend)?;
        Ok(SeenBuyer {
            account: parsed(row, "account_id")?,
            key: text(row, "buyer_key")?,
            buyer: buyer(row, "buyer")?,
            purchases: u64::try_from(purchases).map_err(StoreError::backend)?,
        })
    });
    let seen = seen.collect::<Result<Vec<_>, StoreError>>()?;
    let keys: BTreeSet<&str> = seen.iter().map(|one| one.key.as_str()).collect();
    let keys = serde_json::to_string(&keys).map_err(StoreError::backend)?;
    let rows = all(conn, &mut links_query("", scope, &keys)).await?;
    let links = rows.iter().map(link_from_row);
    let links = links.collect::<Result<_, StoreError>>()?;
    let rows = all(conn, &mut taken_back_query("", scope, &keys)).await?;
    let taken_back = rows.iter().map(|row| {
        let member: Option<MemberId> = parsed_opt(row, "member_id")?;
        Ok(TakenBack {
            scope: scope_of(row)?,
            key: text(row, "buyer_key")?,
            is: member.map_or(BuyerIs::NotAMember, BuyerIs::Member),
        })
    });
    let taken_back = taken_back.collect::<Result<_, StoreError>>()?;

    let mut query = QueryBuilder::new(
        "SELECT id, display_name, disabled_at IS NULL AS is_active FROM members ORDER BY id",
    );
    let rows = all(conn, &mut query).await?;
    let members = rows.iter().map(|row| {
        Ok(MemberNamed {
            id: parsed(row, "id")?,
            name: text(row, "display_name")?,
            is_active: row.try_get("is_active").map_err(StoreError::backend)?,
        })
    });
    let members = members.collect::<Result<_, StoreError>>()?;
    Ok(BuyerNames {
        seen,
        links,
        taken_back,
        members,
        id_key: id_key(conn).await?,
    })
}

impl Store {
    /// Whose `account` is, over time, and who said so last.
    ///
    /// # Errors
    ///
    /// As [`StoreTx::account_holders`].
    pub async fn account_holding(&self, account: AccountId) -> Result<AccountHolding, StoreError> {
        self.begin_read().await?.account_holding(account).await
    }

    /// How `SQLite` runs the four readings of names in `scope`, step by step: the names, what was
    /// said, what was taken back, and the places an id is looked for in.
    ///
    /// # Errors
    ///
    /// Backend failures.
    #[cfg(any(test, feature = "testkit"))]
    pub async fn explain_buyer_names_for_tests(
        &self,
        scope: &AccountScope,
    ) -> Result<[Vec<String>; 4], StoreError> {
        let start = "EXPLAIN QUERY PLAN ";
        let mut steps = [const { Vec::new() }; 4];
        let queries = [
            seen_query(start, scope),
            links_query(start, scope, "[]"),
            taken_back_query(start, scope, "[]"),
            places_query(start, scope),
        ];
        for (steps, mut query) in steps.iter_mut().zip(queries) {
            let rows = query.build().fetch_all(&self.pool).await;
            let rows = rows.map_err(StoreError::from_sqlx)?;
            let details = rows.iter().map(|row| text(row, "detail"));
            *steps = details.collect::<Result<_, _>>()?;
        }
        Ok(steps)
    }
}

impl StoreTx {
    /// The names on the purchases of `scope`, and what was said of them.
    ///
    /// # Errors
    ///
    /// Backend failures, including a row that no longer parses.
    pub async fn buyer_names(&mut self, scope: &AccountScope) -> Result<BuyerNames, StoreError> {
        read_names(&mut self.tx, scope).await
    }

    /// The place in `scope` whose id is asked for: `is_it` says whether that is the id, made with
    /// the key it is given, of the name with that [`Buyer::key`] there. The same places as
    /// [`StoreTx::buyer_names`] has, without counting or comparing any.
    ///
    /// # Errors
    ///
    /// Backend failures, including a row that no longer parses.
    pub async fn find_buyer(
        &mut self,
        scope: &AccountScope,
        is_it: impl Fn(&[u8; 32], BuyerScope, &str) -> bool,
    ) -> Result<Option<FoundBuyer>, StoreError> {
        if is_nothing(scope) {
            return Ok(None);
        }
        let id_key = id_key(&mut self.tx).await?;
        // The key found, where it is asked about and the accounts it is on.
        let mut found: Option<(String, BuyerScope, Vec<AccountId>)> = None;
        for row in all(&mut self.tx, &mut places_query("", scope)).await? {
            let (account, key) = (parsed(&row, "account_id")?, text(&row, "buyer_key")?);
            match &mut found {
                Some((theirs, _, accounts)) if *theirs == key => accounts.push(account),
                Some(_) => {}
                None => {
                    let places = [BuyerScope::Account(account), BuyerScope::Household];
                    let place = places.into_iter().find(|one| is_it(&id_key, *one, &key));
                    found = place.map(|place| (key, place, vec![account]));
                    // One account's is all there is to find.
                    if place.is_some_and(|place| place.account().is_some()) {
                        break;
                    }
                }
            }
        }
        if let Some((key, scope, accounts)) = found {
            let mut query = QueryBuilder::new(
                "SELECT MIN(buyer) AS buyer FROM transactions WHERE buyer_key = ",
            );
            query.push_bind(key);
            push_in(&mut query, "account_id", &accounts);
            let row = query.build().fetch_one(&mut *self.tx).await;
            let buyer = buyer(&row.map_err(StoreError::from_sqlx)?, "buyer")?;
            return Ok(scope.takes(&buyer).then_some(FoundBuyer {
                scope,
                buyer,
                is_on_purchases: true,
            }));
        }
        // What was said for the household of a name on no purchase of a limited reader is not told.
        for row in all(&mut self.tx, &mut links_query("", scope, "[]")).await? {
            let link = link_from_row(&row)?;
            if is_it(&id_key, link.scope, &link.buyer.key()) {
                return Ok(Some(FoundBuyer {
                    scope: link.scope,
                    buyer: link.buyer,
                    is_on_purchases: false,
                }));
            }
        }
        Ok(None)
    }

    /// The account and the [`Buyer::key`] of each name on `transactions`.
    ///
    /// # Errors
    ///
    /// Backend failures, including a row that no longer parses.
    pub async fn buyer_keys_of(
        &mut self,
        transactions: &[TransactionId],
    ) -> Result<BTreeSet<(AccountId, String)>, StoreError> {
        let ids: Vec<String> = transactions.iter().map(ToString::to_string).collect();
        let ids = serde_json::to_string(&ids).map_err(StoreError::backend)?;
        let rows = sqlx::query(
            "SELECT DISTINCT account_id, buyer_key FROM transactions \
             WHERE id IN (SELECT value FROM json_each(?)) AND buyer_key IS NOT NULL",
        )
        .bind(ids)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let places = rows
            .iter()
            .map(|row| Ok((parsed(row, "account_id")?, text(row, "buyer_key")?)));
        places.collect()
    }

    /// Deletes what agents said of `buyer` for single accounts, and answers what it was. What a
    /// member said for one stays.
    ///
    /// # Errors
    ///
    /// Backend failures, including a row that no longer parses.
    pub async fn delete_agents_buyer_links(
        &mut self,
        buyer: &Buyer,
    ) -> Result<Vec<BuyerLinkRecord>, StoreError> {
        let rows = sqlx::query(
            "DELETE FROM buyer_links \
             WHERE buyer_key = ? AND account_id IS NOT NULL AND set_by_agent IS NOT NULL \
             RETURNING id, account_id, buyer, member_id, set_by_member, set_by_agent, set_at",
        )
        .bind(buyer.key())
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        rows.iter().map(link_from_row).collect()
    }

    /// Whether a member took back that `buyer` is `is` where saying it in `scope` would bring it
    /// back: in that place, for the household, which covers every account, or, when `scope` is the
    /// household, for any account.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn is_buyer_taken_back(
        &mut self,
        scope: BuyerScope,
        buyer: &Buyer,
        is: BuyerIs,
    ) -> Result<bool, StoreError> {
        sqlx::query_scalar(
            "SELECT EXISTS (SELECT 1 FROM buyer_answers_taken_back \
             WHERE buyer_key = ?1 AND member_id IS ?2 \
             AND (?3 IS NULL OR account_id IS NULL OR account_id = ?3))",
        )
        .bind(buyer.key())
        .bind(is.member().map(|member| member.to_string()))
        .bind(scope.account().map(|account| account.to_string()))
        .fetch_one(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)
    }

    /// Notes that a member took back that `buyer` is `is`, or with `taken_back` false that one
    /// says it again.
    ///
    /// # Errors
    ///
    /// Backend failures, including an account or a member that does not exist.
    pub async fn note_buyer_taken_back(
        &mut self,
        scope: BuyerScope,
        buyer: &Buyer,
        is: BuyerIs,
        taken_back: bool,
    ) -> Result<(), StoreError> {
        let query = if taken_back {
            "INSERT OR IGNORE INTO buyer_answers_taken_back (buyer_key, account_id, member_id) \
             VALUES (?, ?, ?)"
        } else {
            "DELETE FROM buyer_answers_taken_back \
             WHERE buyer_key = ? AND account_id IS ? AND member_id IS ?"
        };
        sqlx::query(query)
            .bind(buyer.key())
            .bind(scope.account().map(|account| account.to_string()))
            .bind(is.member().map(|member| member.to_string()))
            .execute(&mut *self.tx)
            .await
            .map_err(StoreError::from_sqlx)?;
        Ok(())
    }

    /// Whose `account` is, over time, and who said so last.
    ///
    /// # Errors
    ///
    /// As [`StoreTx::account_holders`].
    pub async fn account_holding(
        &mut self,
        account: AccountId,
    ) -> Result<AccountHolding, StoreError> {
        let history = self.account_holders(account).await?;
        let said = sqlx::query(
            "SELECT set_by_member, set_by_agent, set_at FROM account_holders_said \
             WHERE account_id = ?",
        )
        .bind(account.to_string())
        .fetch_optional(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        let said = said.map(|row| {
            let by = SaidBy {
                member: parsed(&row, "set_by_member")?,
                agent: parsed_opt(&row, "set_by_agent")?,
            };
            Ok::<_, StoreError>((by, time(&row, "set_at")?))
        });
        Ok(AccountHolding {
            history,
            said: said.transpose()?,
        })
    }

    /// Notes who said last whose `account` is.
    ///
    /// # Errors
    ///
    /// Backend failures, including an account that does not exist.
    pub async fn note_holders_said(
        &mut self,
        account: AccountId,
        by: SaidBy,
        at: Timestamp,
    ) -> Result<(), StoreError> {
        sqlx::query(
            "INSERT INTO account_holders_said (account_id, set_by_member, set_by_agent, set_at) \
             VALUES (?, ?, ?, ?) ON CONFLICT (account_id) DO UPDATE SET \
             set_by_member = excluded.set_by_member, set_by_agent = excluded.set_by_agent, \
             set_at = excluded.set_at",
        )
        .bind(account.to_string())
        .bind(by.member.to_string())
        .bind(by.agent.map(|agent| agent.to_string()))
        .bind(at.as_millisecond())
        .execute(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(())
    }
}
