//! Customers (Postiz's name for brands): named groups of channels. The calendar can be
//! narrowed to one customer, and the editor can pick all of a customer's channels at once.

use anyhow::Result;
use rusqlite::OptionalExtension;
use serde::Serialize;

use crate::app::{now, AppState};

#[derive(Serialize, Clone, Debug)]
pub struct Customer {
    pub id: i64,
    pub name: String,
    pub channels: i64,
}

pub const MAX_NAME: usize = 60;

/// Trims and collapses spaces; customer names are short labels.
pub fn clean_name(raw: &str) -> String {
    raw.split_whitespace().collect::<Vec<_>>().join(" ").chars().take(MAX_NAME).collect()
}

pub async fn list(st: &AppState) -> Result<Vec<Customer>> {
    st.db
        .call(|c| {
            let mut s = c.prepare(
                "SELECT cu.id, cu.name, (SELECT COUNT(*) FROM accounts a WHERE a.customer_id=cu.id)
                 FROM customers cu ORDER BY cu.name COLLATE NOCASE",
            )?;
            let v = s
                .query_map([], |r| Ok(Customer { id: r.get(0)?, name: r.get(1)?, channels: r.get(2)? }))?
                .collect::<Result<Vec<_>, _>>()?;
            Ok(v)
        })
        .await
}

pub async fn get(st: &AppState, id: i64) -> Result<Option<Customer>> {
    Ok(list(st).await?.into_iter().find(|c| c.id == id))
}

/// Finds a customer by name, case-insensitively.
pub async fn find(st: &AppState, name: &str) -> Result<Option<Customer>> {
    let name = clean_name(name);
    let key = name.to_lowercase();
    Ok(list(st).await?.into_iter().find(|c| c.name.to_lowercase() == key))
}

/// Puts a channel under the named customer, creating it if needed. An empty name takes
/// the channel out of its customer. A customer left with no channels stays (as an empty
/// group to drop channels into) until it is deleted.
pub async fn assign(st: &AppState, account_id: i64, name: &str) -> Result<Option<i64>> {
    let name = clean_name(name);
    st.db
        .call(move |c| {
            let tx = c.transaction()?;
            let cid: Option<i64> = if name.is_empty() {
                None
            } else {
                let found: Option<i64> =
                    tx.query_row("SELECT id FROM customers WHERE name=?1", [&name], |r| r.get(0)).optional()?;
                Some(match found {
                    Some(id) => id,
                    None => {
                        tx.execute("INSERT INTO customers(name, created_at) VALUES(?1, ?2)", rusqlite::params![name, now()])?;
                        tx.last_insert_rowid()
                    }
                })
            };
            tx.execute("UPDATE accounts SET customer_id=?2 WHERE id=?1", rusqlite::params![account_id, cid])?;
            tx.commit()?;
            Ok(cid)
        })
        .await
}

/// Renames a customer. Renaming onto another customer's name merges the two.
pub async fn rename(st: &AppState, id: i64, name: &str) -> Result<()> {
    let name = clean_name(name);
    anyhow::ensure!(!name.is_empty(), "Give the customer a name.");
    st.db
        .call(move |c| {
            let tx = c.transaction()?;
            let other: Option<i64> = tx
                .query_row("SELECT id FROM customers WHERE name=?1 AND id<>?2", rusqlite::params![name, id], |r| r.get(0))
                .optional()?;
            match other {
                Some(o) => {
                    tx.execute("UPDATE accounts SET customer_id=?1 WHERE customer_id=?2", [o, id])?;
                    tx.execute("DELETE FROM customers WHERE id=?1", [id])?;
                }
                None => {
                    tx.execute("UPDATE customers SET name=?2 WHERE id=?1", rusqlite::params![id, name])?;
                }
            }
            tx.commit()?;
            Ok(())
        })
        .await
}

/// Creates an empty customer. Fails if the name is taken (names ignore case).
pub async fn create(st: &AppState, name: &str) -> Result<i64> {
    let name = clean_name(name);
    anyhow::ensure!(!name.is_empty(), "Give the customer a name.");
    anyhow::ensure!(find(st, &name).await?.is_none(), "A customer named \"{name}\" already exists.");
    st.db
        .call(move |c| {
            c.execute("INSERT INTO customers(name, created_at) VALUES(?1, ?2)", rusqlite::params![name, now()])?;
            Ok(c.last_insert_rowid())
        })
        .await
}

/// Deletes a customer. Its channels stay, without a customer; no posts are touched.
pub async fn delete(st: &AppState, id: i64) -> Result<()> {
    st.db
        .call(move |c| {
            let tx = c.transaction()?;
            tx.execute("UPDATE accounts SET customer_id=NULL WHERE customer_id=?1", [id])?;
            tx.execute("DELETE FROM customers WHERE id=?1", [id])?;
            tx.commit()?;
            Ok(())
        })
        .await
}

#[cfg(test)]
mod tests {
    #[test]
    fn clean_name_trims_and_caps() {
        assert_eq!(super::clean_name("  Green   Fork  "), "Green Fork");
        assert_eq!(super::clean_name(&"x".repeat(100)).len(), super::MAX_NAME);
        assert_eq!(super::clean_name("   "), "");
    }
}
