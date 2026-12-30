//! One payer/contract/cutoff can belong to only one execution ledger.
//! Credentials can rotate, a task can be archived, and the same strategy
//! can run on many accounts. None of those is the identity of a payment.
use crate::{
    market::funding::{Binding, Outcome, Waiting, boundary},
    storage::Store,
    trading::Identity,
};
use anyhow::{Result, ensure};
use chrono::Utc;

pub(super) struct Owner {
    pub db: Store,
    pub key: Identity,
    pub binding: Binding,
}

impl Store {
    /// Commit ownership before releasing a cash event to the strategy. The
    /// local journal still has to post it. If a process exits in between,
    /// only that same task can retry. No mutable "paid" bit in another DB.
    pub(crate) async fn own_payment(
        &self,
        key: &Identity,
        link: &Binding,
        at: i64,
        result: Outcome,
    ) -> Result<Outcome> {
        let Outcome::Paid(amount) = result else {
            return Ok(result);
        };
        ensure!(
            boundary(at)
                && key.environment == "recorded"
                && amount.valid(at, Utc::now().timestamp()),
            "资金费流水时间或账户环境不符"
        );
        let _guard = self.write_guard()?;
        if self.root.join("TRADING_DISABLED").try_exists()? {
            return Ok(Outcome::Pending(Waiting::Identity));
        }
        let mut tx = self.app.begin_with("BEGIN IMMEDIATE").await?;
        let Some(id)=sqlx::query_scalar::<_,String>(
            "SELECT t.id FROM desk_accounts a JOIN desk_tasks t ON a.id=t.account_id AND t.workspace=a.workspace
             WHERE a.workspace=? AND a.id=? AND a.exchange=? AND a.environment=? AND a.revision=? AND a.verified_id=?
             AND a.retired=0 AND a.credential_ref IS NOT NULL AND t.id=? AND t.symbol=? AND t.remote=1"
        ).bind(&key.workspace).bind(&link.account).bind(&key.exchange).bind(&link.environment)
         .bind(link.revision).bind(&link.verified).bind(key.account.strip_prefix("desk-").unwrap_or(""))
         .bind(&key.symbol).fetch_optional(&mut *tx).await? else{
            return Ok(Outcome::Pending(Waiting::Identity))
        };
        sqlx::query("INSERT INTO desk_funding_owners(exchange,environment,verified_id,symbol,cutoff,task_id)
                     VALUES(?,?,?,?,?,?) ON CONFLICT DO NOTHING")
            .bind(&key.exchange).bind(&link.environment).bind(&link.verified).bind(&key.symbol).bind(at)
            .bind(&id).execute(&mut *tx).await?;
        let owner: String = sqlx::query_scalar(
            "SELECT task_id FROM desk_funding_owners
            WHERE exchange=? AND environment=? AND verified_id=? AND symbol=? AND cutoff=?",
        )
        .bind(&key.exchange)
        .bind(&link.environment)
        .bind(&link.verified)
        .bind(&key.symbol)
        .bind(at)
        .fetch_one(&mut *tx)
        .await?;
        tx.commit().await?;
        Ok(if id == owner {
            result
        } else {
            Outcome::Pending(Waiting::Conflict)
        })
    }
}

pub(super) async fn verify(owner: &Option<Owner>, at: i64, result: Outcome) -> Outcome {
    if let Some(o) = owner
        && matches!(result, Outcome::Paid(_))
    {
        return o
            .db
            .own_payment(&o.key, &o.binding, at, result)
            .await
            .unwrap_or(Outcome::Pending(Waiting::Unavailable));
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::market::funding::{Cash, Proof};

    const AT: i64 = 1704067200;
    fn key(task: &str) -> Identity {
        Identity {
            account: format!("desk-{task}"),
            workspace: "test".into(),
            environment: "recorded".into(),
            exchange: "gate".into(),
            symbol: "ETH_USDT".into(),
        }
    }
    fn link(account: &str) -> Binding {
        Binding {
            account: account.into(),
            revision: 1,
            environment: "live".into(),
            verified: format!("verified-{account}"),
        }
    }
    fn fee(at: i64) -> Outcome {
        Outcome::Paid(Cash {
            amount: 0.1111,
            posted_ms: at * 1000 + 18,
            rows: 1,
            proof: Proof::AccountPush,
            full_hour: false,
            reference: [1; 32],
        })
    }
    #[tokio::test]
    async fn multiple_accounts_and_strategies_cannot_consume_one_payment_twice() -> Result<()> {
        let tmp = tempfile::tempdir()?;
        let db = Store::open(tmp.path()).await?;
        sqlx::raw_sql("
            INSERT OR IGNORE INTO workspaces(id) VALUES('test');
            INSERT INTO desk_accounts(id,workspace,environment,exchange,label,verified_id,credential_ref) VALUES
            ('a','test','live','gate','account a','verified-a','key-a'),
            ('b','test','live','gate','account b','verified-b','key-b');
            INSERT INTO desk_direct(id,workspace,account_id,revision,metadata,summary) VALUES
            ('strategy1','test','a',1,'{}','{}'),('strategy2','test','a',1,'{}','{}'),('strategy3','test','b',1,'{}','{}');
            INSERT INTO desk_tasks(id,direct_id,workspace,account_id,symbol,generation,state,follow,remote) VALUES
            ('old','strategy1','test','a','ETH_USDT',1,'stopped',1,1),
            ('new','strategy2','test','a','ETH_USDT',1,'running',1,1),
            ('other','strategy3','test','b','ETH_USDT',1,'running',1,1);
        ").execute(&db.app).await?;
        let a = link("a");
        let b = link("b");
        let (first, second, other) = (key("old"), key("new"), key("other"));
        let payment = fee(AT);
        let conflict = Outcome::Pending(Waiting::Conflict);
        let (x, y, z) = tokio::try_join!(
            db.own_payment(&first, &a, AT, payment),
            db.own_payment(&second, &a, AT, payment),
            db.own_payment(&other, &b, AT, payment)
        )?;
        assert_eq!(z, payment);
        assert!((x == payment && y == conflict) || (x == conflict && y == payment));
        let (winner, loser) = if x == payment {
            (&first, &second)
        } else {
            (&second, &first)
        };
        assert_eq!(db.own_payment(winner, &a, AT, payment).await?, payment);
        assert_eq!(
            db.own_payment(&other, &a, AT, payment).await?,
            Outcome::Pending(Waiting::Identity)
        );
        assert_eq!(
            db.own_payment(loser, &a, AT + 3600, fee(AT + 3600)).await?,
            fee(AT + 3600)
        );
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM desk_funding_owners")
                .fetch_one(&db.app)
                .await?,
            3
        );
        // BTC on the same payer and settlement timestamp belongs to its
        // own isolated task. A replay or a cross-contract delivery may not
        // create a second posting in either ledger.
        sqlx::raw_sql("UPDATE desk_tasks SET isolation=json_object('mode','dual','budget',500) WHERE id='new';
            INSERT INTO desk_tasks(id,direct_id,workspace,account_id,symbol,state,follow,remote,isolation)
            VALUES('btc','strategy1','test','a','BTC_USDT','running',1,1,json_object('mode','dual','budget',300));")
            .execute(&db.app).await?;
        let btc = Identity {
            symbol: "BTC_USDT".into(),
            ..key("btc")
        };
        for _ in 0..2 {
            assert_eq!(db.own_payment(&btc, &a, AT, payment).await?, payment);
            assert_eq!(
                db.own_payment(&key("btc"), &a, AT, payment).await?,
                Outcome::Pending(Waiting::Identity)
            );
        }
        assert_eq!(
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM desk_funding_owners")
                .fetch_one(&db.app)
                .await?,
            4
        );
        // The per-contract lease and the binding constraint are
        // separate defenses from posting ownership.
        assert!(
            sqlx::query("UPDATE desk_tasks SET state='reconcile' WHERE id='old'")
                .execute(&db.app)
                .await
                .is_err()
        );
        assert!(
            sqlx::query("UPDATE desk_accounts SET verified_id='verified-a' WHERE id='b'")
                .execute(&db.app)
                .await
                .is_err()
        );
        sqlx::query(
            "UPDATE desk_accounts SET revision=2,credential_ref='replacement' WHERE id='a'",
        )
        .execute(&db.app)
        .await?;
        assert_eq!(
            db.own_payment(winner, &a, AT, payment).await?,
            Outcome::Pending(Waiting::Identity)
        );
        let new_link = Binding { revision: 2, ..a };
        assert_eq!(
            db.own_payment(loser, &new_link, AT, payment).await?,
            conflict
        );
        let db = Store::open(tmp.path()).await?;
        assert_eq!(
            db.own_payment(loser, &new_link, AT, payment).await?,
            conflict
        );
        Ok(())
    }
}
