//! The banks' names for buyers and what was said of them, narrowed to the accounts a reader sees
//! before anything is grouped or counted; the answers members took back; and who said whose an
//! account is.

use std::collections::BTreeSet;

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
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SeenBuyer {
    pub account: AccountId,
    /// [`Buyer::key`].
    pub key: String,
    /// One of its spellings there, always the same one.
    pub buyer: Buyer,
    pub purchases: u64,
}

/// An answer a member took back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TakenBack {
    pub scope: BuyerScope,
    pub key: String,
    pub is: BuyerIs,
}

/// The names a reader sees, and all that was said of them.
#[derive(Clone, PartialEq, Eq)]
pub struct BuyerNames {
    /// By account and key.
    pub seen: Vec<SeenBuyer>,
    /// Those for the accounts the reader sees, and the household's. What was said for the household
    /// of a name on none of these purchases is left out unless the reader sees every account: that
    /// it was said would tell of the others.
    pub links: Vec<BuyerLinkRecord>,
    /// Left out alike.
    pub taken_back: Vec<TakenBack>,
    /// Every member, disabled ones included.
    pub members: Vec<MemberNamed>,
    /// What the names' ids are made with.
    pub id_key: [u8; 32],
}

/// Counts alone: the rest holds names and the key.
impl std::fmt::Debug for BuyerNames {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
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

/// Narrows to `scope`, and to the household's rows, which have no account, if `and_household`.
fn narrow(query: &mut QueryBuilder<Sqlite>, scope: &AccountScope, and_household: bool) {
    let AccountScope::Only(ids) = scope else {
        return;
    };
    query.push(" AND (");
    query.push(if and_household {
        "account_id IS NULL"
    } else {
        "1 = 0"
    });
    if !ids.is_empty() {
        query.push(" OR (1 = 1");
        push_in(query, "account_id", ids);
        query.push(")");
    }
    query.push(")");
}

fn scope_of(row: &SqliteRow) -> Result<BuyerScope, StoreError> {
    let account: Option<AccountId> = parsed_opt(row, "account_id")?;
    Ok(account.map_or(BuyerScope::Household, BuyerScope::Account))
}

pub(crate) async fn read_names(
    conn: &mut SqliteConnection,
    scope: &AccountScope,
) -> Result<BuyerNames, StoreError> {
    let mut query = QueryBuilder::new(
        "SELECT account_id, buyer_key, MIN(buyer) AS buyer, COUNT(*) AS purchases \
         FROM transactions WHERE buyer_key IS NOT NULL",
    );
    narrow(&mut query, scope, false);
    query.push(" GROUP BY account_id, buyer_key ORDER BY account_id, buyer_key");
    let rows = all(conn, &mut query).await?;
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
    let is_told = |of: BuyerScope, key: &str| {
        *scope == AccountScope::All || of != BuyerScope::Household || keys.contains(key)
    };

    let mut query = QueryBuilder::new(
        "SELECT id, account_id, buyer, member_id, set_by_member, set_by_agent, set_at \
         FROM buyer_links WHERE 1 = 1",
    );
    narrow(&mut query, scope, true);
    let rows = all(conn, &mut query).await?;
    let links = rows.iter().map(link_from_row);
    let mut links = links.collect::<Result<Vec<_>, StoreError>>()?;
    links.retain(|link| is_told(link.scope, &link.buyer.key()));

    let mut query = QueryBuilder::new(
        "SELECT buyer_key, account_id, member_id FROM buyer_answers_taken_back WHERE 1 = 1",
    );
    narrow(&mut query, scope, true);
    let rows = all(conn, &mut query).await?;
    let taken_back = rows.iter().map(|row| {
        let member: Option<MemberId> = parsed_opt(row, "member_id")?;
        Ok(TakenBack {
            scope: scope_of(row)?,
            key: text(row, "buyer_key")?,
            is: member.map_or(BuyerIs::NotAMember, BuyerIs::Member),
        })
    });
    let mut taken_back = taken_back.collect::<Result<Vec<_>, StoreError>>()?;
    taken_back.retain(|one| is_told(one.scope, &one.key));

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
    let id_key: Vec<u8> = sqlx::query_scalar("SELECT key FROM buyer_id_key WHERE id = 1")
        .fetch_one(conn)
        .await
        .map_err(StoreError::from_sqlx)?;
    Ok(BuyerNames {
        seen,
        links,
        taken_back,
        members,
        id_key: id_key
            .try_into()
            .map_err(|_| corrupt("the key of the names' ids isn't 32 bytes"))?,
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

    /// The [`Buyer::key`] of each name on `transactions`.
    ///
    /// # Errors
    ///
    /// Backend failures.
    pub async fn buyer_keys_of(
        &mut self,
        transactions: &[TransactionId],
    ) -> Result<BTreeSet<String>, StoreError> {
        let ids: Vec<String> = transactions.iter().map(ToString::to_string).collect();
        let ids = serde_json::to_string(&ids).map_err(StoreError::backend)?;
        let keys: Vec<String> = sqlx::query_scalar(
            "SELECT DISTINCT buyer_key FROM transactions \
             WHERE id IN (SELECT value FROM json_each(?)) AND buyer_key IS NOT NULL",
        )
        .bind(ids)
        .fetch_all(&mut *self.tx)
        .await
        .map_err(StoreError::from_sqlx)?;
        Ok(keys.into_iter().collect())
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
