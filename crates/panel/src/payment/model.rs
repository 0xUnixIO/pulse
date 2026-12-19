//! 套餐（plans）和订单（orders）表。JSON 字段与 Go 的 `plans.Plan`、`orders.Order` 相同。

use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::postgres::PgRow;
use sqlx::{PgExecutor, Row};

use crate::model::user::GoTime;

pub const TYPE_SUBSCRIPTION: &str = "subscription";

pub const ORDER_PENDING: &str = "pending";
/// 一直没付款，Stripe 结账页已过期（[`crate::payment::expire_stale_orders`]）。
pub const ORDER_EXPIRED: &str = "expired";

#[derive(Clone, Debug, Serialize, sqlx::FromRow)]
pub struct Plan {
    pub id: String,
    pub name: String,
    pub description: String,
    /// "subscription" 或 "one_time"。
    #[serde(rename = "type")]
    #[sqlx(rename = "type")]
    pub kind: String,
    pub price_cents: i64,
    pub currency: String,
    pub stripe_price_id: String,
    pub traffic_limit: i64,
    /// 0 表示不限期。
    pub duration_days: i64,
    pub data_limit_reset_strategy: String,
    /// 逗号分隔的用户组 id。
    pub user_group_ids: String,
    pub sort_order: i64,
    pub enabled: bool,
    /// -1 表示不限量。
    pub stock_limit: i64,
    pub stock_sold: i64,
    #[sqlx(try_from = "String")]
    pub created_at: GoTime,
}

const PLAN_COLUMNS: &str = "id, COALESCE(name, '') AS name, COALESCE(description, '') AS description, COALESCE(type, '') AS type, \
    COALESCE(price_cents, 0) AS price_cents, COALESCE(currency, '') AS currency, COALESCE(stripe_price_id, '') AS stripe_price_id, \
    COALESCE(traffic_limit, 0) AS traffic_limit, COALESCE(duration_days, 0) AS duration_days, \
    COALESCE(data_limit_reset_strategy, '') AS data_limit_reset_strategy, user_group_ids, COALESCE(sort_order, 0) AS sort_order, \
    COALESCE(enabled, 0) <> 0 AS enabled, COALESCE(stock_limit, -1) AS stock_limit, \
    COALESCE(stock_sold, 0) AS stock_sold, COALESCE(created_at, '') AS created_at";

impl Plan {
    pub async fn get(db: impl PgExecutor<'_>, id: &str) -> sqlx::Result<Option<Self>> {
        Ok(Self::select(db, "id = $1", &[id]).await?.into_iter().next())
    }

    /// `where_sql` 是 `WHERE` 之后的部分，只能用 `$n` 绑定参数。
    pub async fn select(db: impl PgExecutor<'_>, where_sql: &'static str, binds: &[&str]) -> sqlx::Result<Vec<Self>> {
        let sql = format!("SELECT {PLAN_COLUMNS} FROM plans WHERE {where_sql}");
        let mut q = sqlx::query_as::<_, Self>(sqlx::AssertSqlSafe(sql));
        for b in binds {
            q = q.bind(*b);
        }
        q.fetch_all(db).await
    }

    /// 还能卖几份；不限量时为 `None`。
    pub fn stock_remaining(&self) -> Option<i64> {
        (self.stock_limit != -1).then(|| self.stock_limit - self.stock_sold)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Order {
    pub id: String,
    pub user_id: String,
    pub plan_id: String,
    pub email: String,
    pub stripe_session_id: String,
    pub stripe_subscription_id: String,
    pub stripe_customer_id: String,
    pub status: String,
    pub amount_cents: i64,
    pub quantity: i32,
    pub currency: String,
    #[serde(with = "crate::time::go")]
    pub created_at: DateTime<Utc>,
    /// Go 里是不带 omitempty 的指针：没有时输出 null。
    #[serde(with = "crate::time::go_opt")]
    pub paid_at: Option<DateTime<Utc>>,
    /// 最近处理过的 Stripe invoice，invoice.paid 去重用。
    pub last_invoice_id: String,
}

const ORDER_COLUMNS: &str = "id, COALESCE(user_id, '') AS user_id, COALESCE(plan_id, '') AS plan_id, COALESCE(email, '') AS email, \
    COALESCE(stripe_session_id, '') AS stripe_session_id, COALESCE(stripe_subscription_id, '') AS stripe_subscription_id, \
    COALESCE(stripe_customer_id, '') AS stripe_customer_id, COALESCE(status, '') AS status, COALESCE(amount_cents, 0) AS amount_cents, \
    quantity, COALESCE(currency, '') AS currency, COALESCE(created_at, '') AS created_at, paid_at, \
    COALESCE(last_invoice_id, '') AS last_invoice_id";

impl<'r> sqlx::FromRow<'r, PgRow> for Order {
    fn from_row(r: &'r PgRow) -> sqlx::Result<Self> {
        let created_at: String = r.try_get("created_at")?;
        let paid_at: Option<String> = r.try_get("paid_at")?;
        Ok(Self {
            id: r.try_get("id")?,
            user_id: r.try_get("user_id")?,
            plan_id: r.try_get("plan_id")?,
            email: r.try_get("email")?,
            stripe_session_id: r.try_get("stripe_session_id")?,
            stripe_subscription_id: r.try_get("stripe_subscription_id")?,
            stripe_customer_id: r.try_get("stripe_customer_id")?,
            status: r.try_get("status")?,
            amount_cents: r.try_get("amount_cents")?,
            quantity: r.try_get("quantity")?,
            currency: r.try_get("currency")?,
            created_at: crate::time::parse(&created_at).unwrap_or_else(crate::time::zero),
            paid_at: paid_at.as_deref().and_then(crate::time::parse),
            last_invoice_id: r.try_get("last_invoice_id")?,
        })
    }
}

impl Order {
    /// `where_sql` 是 `WHERE` 之后的部分（可带 ORDER BY / LIMIT / FOR UPDATE），只能用 `$n` 绑定参数。
    pub async fn select(db: impl PgExecutor<'_>, where_sql: &'static str, binds: &[&str]) -> sqlx::Result<Vec<Self>> {
        let sql = format!("SELECT {ORDER_COLUMNS} FROM orders WHERE {where_sql}");
        let mut q = sqlx::query_as::<_, Self>(sqlx::AssertSqlSafe(sql));
        for b in binds {
            q = q.bind(*b);
        }
        q.fetch_all(db).await
    }

    pub async fn select_one(db: impl PgExecutor<'_>, where_sql: &'static str, bind: &str) -> sqlx::Result<Option<Self>> {
        Ok(Self::select(db, where_sql, &[bind]).await?.into_iter().next())
    }

    /// 购买份数；quantity 字段上线前的旧订单按 1 份。
    pub fn units(&self) -> i64 {
        i64::from(self.quantity.max(1))
    }
}
