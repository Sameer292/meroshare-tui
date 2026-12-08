use std::fs;
use std::path::Path;

use anyhow::{Context, Result};
use rusqlite::{params, Connection};

#[derive(Clone, Default)]
pub struct Account {
    pub id: i64,
    pub name: String,
    pub client_id: i64,
    pub username: String,
    pub password: String,
    pub demat: String,
    pub client_code: String,
    pub crn: String,
    pub transaction_pin: String,
    pub email: String,
    pub contact: String,
    pub expires_at: String,
    pub demat_expires_at: String,
    pub password_expires_at: String,
}

pub struct Db {
    conn: Connection,
}

impl Db {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).context("creating data dir")?;
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
            fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(path)?;
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))?;
        }
        let conn = Connection::open(path).context("opening database")?;
        Self::initialize(conn)
    }

    fn initialize(conn: Connection) -> Result<Self> {
        conn.execute_batch(
            "CREATE TABLE IF NOT EXISTS accounts (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                name TEXT NOT NULL,
                client_id INTEGER NOT NULL,
                username TEXT NOT NULL,
                password TEXT NOT NULL,
                demat TEXT NOT NULL,
                client_code TEXT NOT NULL,
                created_at TEXT NOT NULL DEFAULT (datetime('now'))
            );
            CREATE TABLE IF NOT EXISTS application_attempts (
                demat TEXT NOT NULL,
                issue_id INTEGER NOT NULL,
                status TEXT NOT NULL,
                PRIMARY KEY (demat, issue_id)
            );",
        )
        .context("creating schema")?;
        let columns = conn
            .prepare("PRAGMA table_info(accounts)")?
            .query_map([], |r| r.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for column in [
            "crn",
            "transaction_pin",
            "email",
            "contact",
            "expires_at",
            "demat_expires_at",
            "password_expires_at",
        ] {
            if !columns.iter().any(|c| c == column) {
                conn.execute_batch(&format!(
                    "ALTER TABLE accounts ADD COLUMN {column} TEXT NOT NULL DEFAULT '';"
                ))?;
            }
        }
        Ok(Self { conn })
    }

    pub fn list(&self) -> Result<Vec<Account>> {
        let mut stmt = self.conn.prepare(
            "SELECT id,name,client_id,username,password,demat,client_code,crn,transaction_pin,email,contact,expires_at,demat_expires_at,password_expires_at
             FROM accounts ORDER BY name COLLATE NOCASE",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(Account {
                id: r.get(0)?,
                name: r.get(1)?,
                client_id: r.get(2)?,
                username: r.get(3)?,
                password: r.get(4)?,
                demat: r.get(5)?,
                client_code: r.get(6)?,
                crn: r.get(7)?,
                transaction_pin: r.get(8)?,
                email: r.get(9)?,
                contact: r.get(10)?,
                expires_at: r.get(11)?,
                demat_expires_at: r.get(12)?,
                password_expires_at: r.get(13)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    pub fn save(&self, a: &Account) -> Result<i64> {
        if a.id == 0 {
            self.conn.execute(
                "INSERT INTO accounts (name,client_id,username,password,demat,client_code,crn,transaction_pin,email,contact,expires_at,demat_expires_at,password_expires_at)
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13)",
                params![a.name, a.client_id, a.username, a.password, a.demat, a.client_code, a.crn, a.transaction_pin, a.email, a.contact, a.expires_at, a.demat_expires_at, a.password_expires_at],
            )?;
        } else {
            self.conn.execute(
                "UPDATE accounts SET name=?1,client_id=?2,username=?3,password=?4,demat=?5,client_code=?6,crn=?7,transaction_pin=?8,email=?9,contact=?10,expires_at=?11,demat_expires_at=?12,password_expires_at=?13 WHERE id=?14",
                params![a.name, a.client_id, a.username, a.password, a.demat, a.client_code, a.crn, a.transaction_pin, a.email, a.contact, a.expires_at, a.demat_expires_at, a.password_expires_at, a.id],
            )?;
        }
        Ok(if a.id == 0 {
            self.conn.last_insert_rowid()
        } else {
            a.id
        })
    }

    pub fn delete(&self, id: i64) -> Result<()> {
        self.conn
            .execute("DELETE FROM accounts WHERE id=?1", params![id])
            .context("deleting account")?;
        Ok(())
    }

    pub fn attempts(&self, issue_id: i64) -> Result<Vec<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT demat,status FROM application_attempts WHERE issue_id=?1")?;
        let rows = stmt.query_map([issue_id], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<Vec<_>>>()?)
    }

    // shortcut: unknown outcomes need manual reconciliation after checking MeroShare; add a reconciliation UI when needed.
    pub fn record_attempts(&mut self, demats: &[String], issue_id: i64) -> Result<()> {
        let tx = self.conn.transaction()?;
        for demat in demats {
            tx.execute(
                "INSERT INTO application_attempts (demat,issue_id,status) VALUES (?1,?2,'Outcome unknown; verify in MeroShare before applying again')",
                params![demat, issue_id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn finish_attempt(
        &self,
        demat: &str,
        issue_id: i64,
        success: bool,
        unknown: bool,
    ) -> Result<()> {
        if success {
            self.conn.execute(
                "UPDATE application_attempts SET status='Applied successfully' WHERE demat=?1 AND issue_id=?2",
                params![demat, issue_id],
            )?;
        } else if !unknown {
            self.conn.execute(
                "DELETE FROM application_attempts WHERE demat=?1 AND issue_id=?2",
                params![demat, issue_id],
            )?;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn account() -> Account {
        Account {
            id: 0,
            name: "Test".into(),
            client_id: 1,
            username: "01234567".into(),
            password: "test-password".into(),
            demat: "1301000001234567".into(),
            client_code: "10000".into(),
            crn: "test-crn".into(),
            transaction_pin: "1234".into(),
            email: "test@example.invalid".into(),
            contact: "9800000000".into(),
            expires_at: "2027-12-08".into(),
            demat_expires_at: "2027-07-01".into(),
            password_expires_at: "2027-03-08".into(),
        }
    }

    pub fn memory_db() -> Db {
        Db::initialize(Connection::open_in_memory().unwrap()).unwrap()
    }

    #[test]
    fn migration_preserves_existing_accounts_and_credentials_roundtrip() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE accounts (id INTEGER PRIMARY KEY,name TEXT,client_id INTEGER,username TEXT,password TEXT,demat TEXT,client_code TEXT);
            INSERT INTO accounts VALUES (1,'Old',1,'user','password','demat','code');").unwrap();
        let db = Db::initialize(conn).unwrap();
        let mut old = db.list().unwrap().remove(0);
        assert_eq!(old.password, "password");
        assert!(old.crn.is_empty());
        assert!(old.email.is_empty());
        assert!(old.expires_at.is_empty());
        old.crn = "crn".into();
        old.transaction_pin = "0123".into();
        db.save(&old).unwrap();
        assert_eq!(db.list().unwrap()[0].transaction_pin, "0123");
        db.save(&account()).unwrap();
        assert_eq!(db.list().unwrap().len(), 2);
        db.delete(old.id).unwrap();
        assert_eq!(db.list().unwrap().len(), 1);
    }

    #[test]
    fn credentials_and_attempt_guards_persist_across_restart() {
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("meroshare-test-{}-{unique}.db", std::process::id()));
        {
            let mut db = Db::open(&path).unwrap();
            db.save(&account()).unwrap();
            db.record_attempts(&[account().demat], 794).unwrap();
        }
        let db = Db::open(&path).unwrap();
        assert_eq!(db.list().unwrap()[0].crn, "test-crn");
        assert_eq!(db.list().unwrap()[0].email, "test@example.invalid");
        assert_eq!(db.list().unwrap()[0].contact, "9800000000");
        assert_eq!(db.list().unwrap()[0].password_expires_at, "2027-03-08");
        assert_eq!(db.attempts(794).unwrap().len(), 1);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        drop(db);
        std::fs::remove_file(path).unwrap();
    }

    #[test]
    fn attempt_guard_survives_unknown_results_and_rejects_duplicates_atomically() {
        let mut db = memory_db();
        db.record_attempts(&["a".into()], 1).unwrap();
        assert!(db.record_attempts(&["b".into(), "a".into()], 1).is_err());
        assert_eq!(db.attempts(1).unwrap().len(), 1);
        db.finish_attempt("a", 1, false, true).unwrap();
        assert_eq!(db.attempts(1).unwrap().len(), 1);
        db.finish_attempt("a", 1, false, false).unwrap();
        assert!(db.attempts(1).unwrap().is_empty());
        db.record_attempts(&["a".into()], 1).unwrap();
        db.finish_attempt("a", 1, true, false).unwrap();
        assert_eq!(db.attempts(1).unwrap()[0].1, "Applied successfully");
    }
}
