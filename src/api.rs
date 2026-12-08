use anyhow::{anyhow, Context};
use reqwest::blocking::{Client, RequestBuilder, Response};
use reqwest::header::{HeaderMap, HeaderValue, AUTHORIZATION};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::env;
use std::sync::{Arc, Mutex};

use crate::db::Account;

type LoginKey = (String, i64, String, String);

#[derive(Clone, Default)]
pub struct AuthCache {
    tokens: Arc<Mutex<HashMap<LoginKey, String>>>,
}

impl AuthCache {
    fn key(account: &Account, base: &str) -> LoginKey {
        (
            base.trim_end_matches('/').into(),
            account.client_id,
            account.username.clone(),
            account.password.clone(),
        )
    }

    fn token(&self, account: &Account, base: &str) -> anyhow::Result<String> {
        let key = Self::key(account, base);
        let mut tokens = self
            .tokens
            .lock()
            .map_err(|_| anyhow!("Authentication cache unavailable"))?;
        // Keep simultaneous panel requests from logging the same account in twice.
        if let Some(token) = tokens.get(&key) {
            return Ok(token.clone());
        }
        let token = login(
            account.client_id,
            &account.username,
            &account.password,
            &key.0,
        )?;
        tokens.insert(key, token.clone());
        Ok(token)
    }

    fn invalidate(&self, account: &Account, base: &str, rejected: &str) -> anyhow::Result<()> {
        let mut tokens = self
            .tokens
            .lock()
            .map_err(|_| anyhow!("Authentication cache unavailable"))?;
        let key = Self::key(account, base);
        if tokens.get(&key).is_some_and(|token| token == rejected) {
            tokens.remove(&key);
        }
        Ok(())
    }

    pub fn send(
        &self,
        account: &Account,
        base: &str,
        request: RequestBuilder,
        retry_auth: bool,
    ) -> anyhow::Result<Response> {
        let token = self.token(account, base)?;
        let retry = if retry_auth {
            request.try_clone()
        } else {
            None
        };
        let response = request
            .header(AUTHORIZATION, &token)
            .send()
            .map_err(|e| e.without_url())?;
        if response.status() != reqwest::StatusCode::UNAUTHORIZED {
            return Ok(response);
        }
        self.invalidate(account, base, &token)?;
        // A share application must never be retried automatically.
        let Some(retry) = retry else {
            return Ok(response);
        };
        let token = self.token(account, base)?;
        let response = retry
            .header(AUTHORIZATION, &token)
            .send()
            .map_err(|e| e.without_url())?;
        if response.status() == reqwest::StatusCode::UNAUTHORIZED {
            self.invalidate(account, base, &token)?;
        }
        Ok(response)
    }
}

pub(crate) fn headers() -> HeaderMap {
    let mut h = HeaderMap::new();
    h.insert("Content-Type", HeaderValue::from_static("application/json"));
    h.insert(
        "Accept",
        HeaderValue::from_static("application/json, text/plain, */*"),
    );
    h.insert(
        "Origin",
        HeaderValue::from_static("https://meroshare.cdsc.com.np"),
    );
    h.insert("Cache-Control", HeaderValue::from_static("no-cache"));
    h.insert("Pragma", HeaderValue::from_static("no-cache"));
    h.insert(
        "Referer",
        HeaderValue::from_static("https://meroshare.cdsc.com.np/"),
    );
    h.insert(
        "User-Agent",
        HeaderValue::from_static("Mozilla/5.0 (X11; Linux x86_64) Chrome/144.0.0.0 Safari/537.36"),
    );
    h
}

fn f64_at(v: &Value, key: &str) -> f64 {
    v.get(key).and_then(|x| x.as_f64()).unwrap_or(0.0)
}

fn str_at(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(|x| x.as_str())
        .map(String::from)
        .unwrap_or_default()
}

#[derive(Debug, Clone)]
pub struct Holding {
    pub script: String,
    pub company: String,
    pub qty: f64,
    pub prev_close: f64,
    pub val_prev_close: f64,
    pub ltp: f64,
    pub val_ltp: f64,
}

#[derive(Debug, Clone)]
pub struct PortfolioSummary {
    pub name: String,
    pub username: String,
    pub email: String,
    pub total_shares: f64,
    pub prev_close: f64,
    pub last_traded: f64,
    pub profit_loss: f64,
    pub holdings: Vec<Holding>,
}

fn login(client_id: i64, username: &str, password: &str, base: &str) -> anyhow::Result<String> {
    let client = Client::builder()
        .default_headers(headers())
        .timeout(std::time::Duration::from_secs(30))
        .build()?;
    let res = client
        .post(format!("{base}/meroShare/auth/"))
        .header(AUTHORIZATION, "null")
        .json(&json!({
            "clientId": client_id,
            "username": username,
            "password": password,
        }))
        .send()
        .context("login request failed")?;
    if !res.status().is_success() {
        return Err(anyhow!("login failed: HTTP {}", res.status()));
    }
    let token = res
        .headers()
        .get(AUTHORIZATION)
        .context("no authorization header in login response")?
        .to_str()
        .context("invalid authorization header")?
        .to_string();
    Ok(token)
}

pub fn get_own_detail(auth: &AuthCache, account: &Account, base: &str) -> anyhow::Result<Value> {
    let client = Client::builder()
        .default_headers(headers())
        .timeout(std::time::Duration::from_secs(30))
        .build()?;
    let res = auth
        .send(
            account,
            base,
            client.get(format!("{base}/meroShare/ownDetail/")),
            true,
        )
        .context("own detail request failed")?;
    if !res.status().is_success() {
        return Err(anyhow!("own detail failed: HTTP {}", res.status()));
    }
    res.json().context("invalid own detail JSON")
}

pub fn verify_account(
    auth: &AuthCache,
    mut account: Account,
    base: &str,
) -> anyhow::Result<Account> {
    let detail = get_own_detail(auth, &account, base.trim_end_matches('/'))?;
    let required = |key: &str| -> anyhow::Result<String> {
        detail[key]
            .as_str()
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .with_context(|| format!("Missing {key} in account details"))
    };
    account.name = required("name")?;
    account.demat = required("demat")?;
    if account.demat.len() != 16 || !account.demat.bytes().all(|b| b.is_ascii_digit()) {
        return Err(anyhow!("Account details contain an invalid Demat"));
    }
    account.client_code = required("clientCode")?;
    account.email = str_at(&detail, "email");
    account.contact = str_at(&detail, "contact");
    let date = |display: &str, raw: &str| {
        let text = str_at(&detail, display);
        if text.is_empty() {
            str_at(&detail, raw)
        } else {
            text
        }
    };
    account.expires_at = date("expiredDateStr", "expiredDate");
    account.demat_expires_at = str_at(&detail, "dematExpiryDate");
    account.password_expires_at = date("passwordExpiryDateStr", "passwordExpiryDate");
    Ok(account)
}

pub fn get_portfolio(auth: &AuthCache, account: &Account, base: &str) -> anyhow::Result<Value> {
    let client = Client::builder()
        .default_headers(headers())
        .timeout(std::time::Duration::from_secs(30))
        .build()?;
    let res = auth
        .send(
            account,
            base,
            client
                .post(format!("{base}/meroShareView/myPortfolio/"))
                .json(&json!({
                    "sortBy": "script",
                    "demat": [&account.demat],
                    "clientCode": account.client_code,
                    "page": 1,
                    "size": 200,
                    "sortAsc": true,
                })),
            true,
        )
        .context("portfolio request failed")?;
    if !res.status().is_success() {
        return Err(anyhow!("portfolio failed: HTTP {}", res.status()));
    }
    res.json().context("invalid portfolio JSON")
}

fn parse_portfolio(data: Value, account: &Account) -> PortfolioSummary {
    let holdings: Vec<Holding> = data
        .get("meroShareMyPortfolio")
        .and_then(|a| a.as_array())
        .map(|arr| {
            arr.iter()
                .map(|h| Holding {
                    script: str_at(h, "script"),
                    company: str_at(h, "scriptDesc"),
                    qty: f64_at(h, "currentBalance"),
                    prev_close: str_at(h, "previousClosingPrice").parse().unwrap(),
                    val_prev_close: f64_at(h, "valueOfPrevClosingPrice"),
                    ltp: str_at(h, "lastTransactionPrice").parse().unwrap(),
                    val_ltp: f64_at(h, "valueOfLastTransPrice"),
                })
                .collect()
        })
        .unwrap_or_default();
    let mut holdings = holdings;
    holdings.sort_by_key(|h| h.script.to_lowercase());

    let total_shares = holdings.iter().map(|h| h.qty).sum();
    let prev_close = f64_at(&data, "totalValueOfPrevClosingPrice");
    let last_traded = f64_at(&data, "totalValueOfLastTransPrice");

    PortfolioSummary {
        name: account.name.clone(),
        username: account.username.clone(),
        email: account.email.clone(),
        total_shares,
        prev_close,
        last_traded,
        profit_loss: last_traded - prev_close,
        holdings,
    }
}

pub fn fetch_account(acc: &Account, auth: &AuthCache) -> anyhow::Result<PortfolioSummary> {
    let base = env::var("BASE_URL").context("BASE_URL must be set")?;
    let base = base.trim_end_matches('/');
    let data = get_portfolio(auth, acc, base)?;
    Ok(parse_portfolio(data, acc))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::tests::account;
    use crate::issues::tests::{login_reply, mock};
    use std::thread;

    fn profile() -> Value {
        json!({"name":"Fetched Name", "username":"01234567", "demat":"1301000001234567", "clientCode":"10000",
            "email":"test@example.invalid", "contact":"9800000000", "expiredDateStr":"2027-12-08",
            "dematExpiryDate":"2027-07-01", "passwordExpiryDateStr":"2027-03-08"})
    }

    #[test]
    fn login_details_populate_an_account_and_reuse_the_token_for_portfolio() {
        let (base, server) = mock(vec![
            login_reply(),
            ("GET /meroShare/ownDetail/", 200, Some(profile())),
            ("POST /meroShareView/myPortfolio/", 200, Some(json!({}))),
        ]);
        let auth = AuthCache::default();
        let candidate = Account {
            client_id: 1,
            username: "01234567".into(),
            password: " password ".into(),
            ..Account::default()
        };
        let verified = verify_account(&auth, candidate, &base).unwrap();
        assert_eq!(verified.name, "Fetched Name");
        assert_eq!(verified.demat, "1301000001234567");
        assert_eq!(verified.client_code, "10000");
        assert_eq!(verified.email, "test@example.invalid");
        assert_eq!(verified.contact, "9800000000");
        assert_eq!(verified.password_expires_at, "2027-03-08");
        get_portfolio(&auth.clone(), &verified, &base).unwrap();
        let requests = server.join().unwrap();
        assert_eq!(requests.len(), 3);
        assert_eq!(
            requests[0].1,
            json!({"clientId":1,"username":"01234567","password":" password "})
        );
        assert_eq!(requests[2].1["demat"], json!(["1301000001234567"]));
        assert_eq!(requests[2].1["clientCode"], "10000");
    }

    #[test]
    fn account_verification_rejects_missing_or_invalid_identity_fields() {
        for (key, invalid) in [
            ("name", Value::Null),
            ("demat", json!("123")),
            ("demat", json!("130100000123456x")),
            ("clientCode", json!("")),
        ] {
            let mut response = profile();
            response[key] = invalid;
            let (base, server) = mock(vec![
                login_reply(),
                ("GET /meroShare/ownDetail/", 200, Some(response)),
            ]);
            assert!(verify_account(&AuthCache::default(), account(), &base).is_err());
            assert_eq!(server.join().unwrap().len(), 2);
        }
    }

    #[test]
    fn cached_tokens_refresh_once_on_unauthorized_reads() {
        let own = "GET /meroShare/ownDetail/";
        let (base, server) = mock(vec![
            login_reply(),
            (own, 200, Some(json!({}))),
            (own, 401, Some(json!({}))),
            login_reply(),
            (own, 200, Some(json!({}))),
            (own, 200, Some(json!({}))),
        ]);
        let auth = AuthCache::default();
        for _ in 0..3 {
            get_own_detail(&auth.clone(), &account(), &base).unwrap();
        }
        let requests = server.join().unwrap();
        assert_eq!(
            requests
                .iter()
                .filter(|(p, _)| p.ends_with("/auth/"))
                .count(),
            2
        );
    }

    #[test]
    fn rejected_reads_do_not_loop_or_refresh_for_non_auth_errors() {
        for http in [401, 403, 500] {
            let mut replies = vec![
                login_reply(),
                ("GET /meroShare/ownDetail/", http, Some(json!({}))),
            ];
            if http == 401 {
                replies.extend([
                    login_reply(),
                    ("GET /meroShare/ownDetail/", http, Some(json!({}))),
                ]);
            }
            let (base, server) = mock(replies);
            let auth = AuthCache::default();
            assert!(get_own_detail(&auth, &account(), &base).is_err());
            assert_eq!(
                server.join().unwrap().len(),
                if http == 401 { 4 } else { 2 }
            );
            assert_eq!(auth.tokens.lock().unwrap().is_empty(), http == 401);
        }
    }

    #[test]
    fn concurrent_panels_share_one_login() {
        let (base, server) = mock(vec![
            login_reply(),
            ("GET /meroShare/ownDetail/", 200, Some(json!({}))),
            ("GET /meroShare/ownDetail/", 200, Some(json!({}))),
        ]);
        let auth = AuthCache::default();
        let workers = (0..2)
            .map(|_| {
                let auth = auth.clone();
                let base = base.clone();
                thread::spawn(move || get_own_detail(&auth, &account(), &base).unwrap())
            })
            .collect::<Vec<_>>();
        for worker in workers {
            worker.join().unwrap();
        }
        assert_eq!(server.join().unwrap().len(), 3);
    }

    #[test]
    fn tokens_are_scoped_to_credentials_and_server_and_stale_failures_keep_new_tokens() {
        let auth = AuthCache::default();
        let account = account();
        let base = "http://127.0.0.1:1";
        let key = AuthCache::key(&account, base);
        auth.tokens
            .lock()
            .unwrap()
            .insert(key.clone(), "first-token".into());
        assert_eq!(
            auth.token(&account, &format!("{base}/")).unwrap(),
            "first-token"
        );
        let mut changed = account.clone();
        changed.password = "changed".into();
        assert!(AuthCache::key(&changed, base) != key);
        changed = account.clone();
        changed.username = "another".into();
        assert!(AuthCache::key(&changed, base) != key);
        changed = account.clone();
        changed.client_id += 1;
        assert!(AuthCache::key(&changed, base) != key);
        assert!(AuthCache::key(&account, "http://127.0.0.1:2") != key);
        auth.tokens
            .lock()
            .unwrap()
            .insert(key, "refreshed-token".into());
        auth.invalidate(&account, base, "first-token").unwrap();
        assert_eq!(auth.token(&account, base).unwrap(), "refreshed-token");
        auth.invalidate(&account, base, "refreshed-token").unwrap();
        assert!(auth.tokens.lock().unwrap().is_empty());
    }
}
