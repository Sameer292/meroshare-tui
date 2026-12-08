use std::collections::{BTreeMap, HashSet};
use std::time::Duration;

use anyhow::{bail, Context, Result};
use reqwest::blocking::{Client, Response};
use serde_json::{json, Value};

use crate::{api, db::Account};

#[derive(Clone)]
pub struct Issue {
    pub id: i64,
    pub scrip: String,
    pub company: String,
    pub kind: String,
    pub group: String,
    pub opens: String,
    pub closes: String,
    pub applied: bool,
    pub applied_accounts: HashSet<String>,
}

impl Issue {
    fn parse(v: &Value) -> Result<Self> {
        Ok(Self {
            id: positive_id(v, "companyShareId")?,
            scrip: required_text(v, "scrip")?,
            company: required_text(v, "companyName")?,
            kind: text(v, "shareTypeName"),
            group: text(v, "subGroup"),
            opens: text(v, "issueOpenDate"),
            closes: text(v, "issueCloseDate"),
            applied_accounts: HashSet::new(),
            // Only an absent action is known to mean a new application.
            applied: v
                .get("action")
                .is_some_and(|a| !a.is_null() && a.as_str() != Some("")),
        })
    }
}

pub struct Catalog {
    pub issues: Vec<Issue>,
    pub errors: Vec<String>,
}

#[derive(Clone)]
pub struct Details {
    pub raw: Value,
    pub min: u64,
    pub max: u64,
    pub multiple: u64,
    pub price: f64,
}

impl Details {
    fn parse(raw: Value, issue_id: i64) -> Result<Self> {
        if positive_id(&raw, "companyShareId")? != issue_id {
            bail!("Issue details do not match the selected issue");
        }
        let min = raw["minUnit"]
            .as_u64()
            .filter(|n| *n > 0)
            .context("Invalid minimum units")?;
        let max = raw["maxUnit"]
            .as_u64()
            .filter(|n| *n >= min)
            .context("Invalid maximum units")?;
        let multiple = raw["multipleOf"]
            .as_u64()
            .filter(|n| *n > 0)
            .context("Invalid unit multiple")?;
        let price = raw["sharePerUnit"]
            .as_f64()
            .filter(|p| p.is_finite() && *p > 0.0)
            .context("Invalid unit price")?;
        Ok(Self {
            raw,
            min,
            max,
            multiple,
            price,
        })
    }

    pub fn validate(&self, quantity: u64) -> Result<()> {
        if quantity < self.min || quantity > self.max || !quantity.is_multiple_of(self.multiple) {
            bail!(
                "Units must be {}–{}, in multiples of {}",
                self.min,
                self.max,
                self.multiple
            );
        }
        if !(self.price * quantity as f64).is_finite() {
            bail!("Invalid application amount");
        }
        Ok(())
    }
}

#[derive(Clone)]
pub struct BankAccount {
    pub bank_id: i64,
    pub customer_id: i64,
    pub branch_id: i64,
    pub type_id: i64,
    pub number: String,
    pub label: String,
}

pub enum ApplicationState {
    Ready,
    Skipped(String),
    Submitting,
    Applied,
    Failed(String),
    Unknown,
}

impl ApplicationState {
    pub fn label(&self) -> &str {
        match self {
            Self::Ready => "Ready",
            Self::Skipped(s) | Self::Failed(s) => s,
            Self::Submitting => "Submitting…",
            Self::Applied => "Applied successfully",
            Self::Unknown => "Outcome unknown — verify in MeroShare; retry blocked",
        }
    }
}

pub struct Applicant {
    pub account: Account,
    pub details: Option<Details>,
    pub banks: Vec<BankAccount>,
    pub bank_selected: Option<usize>,
    pub state: ApplicationState,
}

impl Applicant {
    pub fn ready(&self) -> bool {
        matches!(self.state, ApplicationState::Ready) && self.bank_selected.is_some()
    }
}

pub fn text(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_string()
}

fn required_text(v: &Value, key: &str) -> Result<String> {
    let s = v[key]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .with_context(|| format!("Missing {key}"))?;
    Ok(s.to_string())
}

fn positive_id(v: &Value, key: &str) -> Result<i64> {
    v[key]
        .as_i64()
        .filter(|id| *id > 0)
        .with_context(|| format!("Invalid {key}"))
}

fn response(res: Response) -> Result<Value> {
    let status = res.status();
    if !status.is_success() {
        bail!("MeroShare returned HTTP {status}");
    }
    let v: Value = res.json().context("Invalid MeroShare response")?;
    if v["statusCode"].as_u64().is_some_and(|s| s >= 400) {
        bail!("MeroShare rejected the request (code {})", v["statusCode"]);
    }
    Ok(v)
}

struct Session {
    client: Client,
    base: String,
    account: Account,
    auth: api::AuthCache,
}

impl Session {
    fn new(account: &Account, base: &str, auth: &api::AuthCache) -> Result<Self> {
        let client = Client::builder()
            .default_headers(api::headers())
            .timeout(Duration::from_secs(30))
            .build()?;
        Ok(Self {
            client,
            base: base.trim_end_matches('/').into(),
            account: account.clone(),
            auth: auth.clone(),
        })
    }

    fn get(&self, path: &str) -> Result<Value> {
        response(self.auth.send(
            &self.account,
            &self.base,
            self.client.get(format!("{}/meroShare/{path}", self.base)),
            true,
        )?)
    }

    fn issues(&self) -> Result<Vec<Issue>> {
        let mut issues = Vec::new();
        let mut seen = HashSet::new();
        for page in 1..=100 {
            let v = response(self.auth.send(&self.account, &self.base,
                self.client.post(format!("{}/meroShare/companyShare/applicableIssue/", self.base))
                .json(&json!({
                    "filterFieldParams": [
                        {"key":"companyIssue.companyISIN.script","alias":"Scrip"},
                        {"key":"companyIssue.companyISIN.company.name","alias":"Company Name"},
                        {"key":"companyIssue.assignedToClient.name","value":"","alias":"Issue Manager"}
                    ],
                    "page": page, "size": 100, "searchRoleViewConstants":"VIEW_APPLICABLE_SHARE",
                    "filterDateParams":[
                        {"key":"minIssueOpenDate","condition":"","alias":"","value":""},
                        {"key":"maxIssueCloseDate","condition":"","alias":"","value":""}
                    ]
                })), true)?)?;
            let rows = v["object"]
                .as_array()
                .context("Missing applicable issues list")?;
            for row in rows {
                let issue = Issue::parse(row)?;
                if !seen.insert(issue.id) {
                    bail!("Repeated issue while paging; refresh the list");
                }
                issues.push(issue);
            }
            // totalCount is zero even when the supplied response contains issues.
            if rows.len() < 100 {
                return Ok(issues);
            }
        }
        bail!("Issue list exceeded the pagination limit");
    }

    fn details(&self, id: i64) -> Result<Details> {
        Details::parse(self.get(&format!("active/{id}"))?, id)
    }

    fn eligible(&self, id: i64, account: &Account) -> Result<()> {
        if account.demat.len() != 16 || !account.demat.bytes().all(|b| b.is_ascii_digit()) {
            bail!("Account needs a valid 16-digit Demat");
        }
        let v = self.get(&format!(
            "applicantForm/customerType/{id}/{}",
            account.demat
        ))?;
        if v["status"] != "ACCEPTED" || v["statusCode"] != 202 {
            bail!("Customer is not eligible to apply");
        }
        Ok(())
    }

    fn banks(&self) -> Result<Vec<BankAccount>> {
        let banks = self.get("bank/")?;
        let mut result = Vec::new();
        for bank in banks.as_array().context("Missing bank list")? {
            let bank_id = positive_id(bank, "id")?;
            let details = self.get(&format!("bank/{bank_id}"))?;
            for b in details.as_array().context("Missing bank account details")? {
                let number = required_text(b, "accountNumber")?;
                let suffix: String = number
                    .chars()
                    .rev()
                    .take(4)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect();
                result.push(BankAccount {
                    bank_id,
                    customer_id: positive_id(b, "id")?,
                    branch_id: positive_id(b, "accountBranchId")?,
                    type_id: positive_id(b, "accountTypeId")?,
                    number,
                    label: format!(
                        "{} ••••{} ({})",
                        required_text(bank, "name")?,
                        suffix,
                        text(b, "branchName")
                    ),
                });
            }
        }
        if result.is_empty() {
            bail!("No linked bank accounts");
        }
        Ok(result)
    }
}

pub fn discover(accounts: &[Account], base: &str, auth: &api::AuthCache) -> Catalog {
    let mut all = BTreeMap::new();
    let mut errors = Vec::new();
    let mut seen = HashSet::new();
    for a in accounts {
        if !seen.insert(&a.demat) {
            continue;
        }
        match Session::new(a, base, auth).and_then(|s| s.issues()) {
            Ok(issues) => {
                for issue in issues {
                    let applied = issue.applied;
                    let issue = all.entry(issue.id).or_insert(issue);
                    if applied {
                        issue.applied_accounts.insert(a.demat.clone());
                    }
                }
            }
            Err(e) => errors.push(format!("{}: {e}", a.name)),
        }
    }
    let mut issues: Vec<Issue> = all.into_values().collect();
    issues.sort_by_key(|i| i.scrip.to_lowercase());
    Catalog { issues, errors }
}

pub fn prepare(account: Account, id: i64, base: &str, auth: &api::AuthCache) -> Applicant {
    let mut applicant = Applicant {
        account,
        details: None,
        banks: Vec::new(),
        bank_selected: None,
        state: ApplicationState::Ready,
    };
    let result = (|| -> Result<()> {
        let session = Session::new(&applicant.account, base, auth)?;
        let available = session.issues()?;
        let eligibility = (|| -> Result<()> {
            let issue = available
                .into_iter()
                .find(|i| i.id == id)
                .context("Issue not available for this account")?;
            applicant.details = Some(session.details(id)?);
            if issue.applied {
                bail!("Already applied / edit only");
            }
            session.eligible(id, &applicant.account)?;
            if applicant.account.crn.trim().is_empty()
                || applicant.account.transaction_pin.trim().is_empty()
            {
                bail!("Add CRN and MPIN in Accounts (e)");
            }
            Ok(())
        })();
        // Bank information remains visible even when this account cannot apply.
        let bank_error = match session.banks() {
            Ok(banks) => {
                applicant.bank_selected = (banks.len() == 1).then_some(0);
                applicant.banks = banks;
                None
            }
            Err(e) => Some(e),
        };
        eligibility?;
        if let Some(e) = bank_error {
            return Err(e);
        }
        Ok(())
    })();
    if let Err(e) = result {
        applicant.state = ApplicationState::Skipped(e.to_string());
    }
    applicant
}

pub enum ApplyResult {
    Success,
    Rejected(String),
    Unknown,
}

fn payload(a: &Account, bank: &BankAccount, id: i64, quantity: u64) -> Result<Value> {
    if a.demat.len() != 16 || !a.demat.bytes().all(|b| b.is_ascii_digit()) {
        bail!("Invalid Demat");
    }
    if a.crn.trim().is_empty() || a.transaction_pin.trim().is_empty() {
        bail!("Missing CRN or transaction PIN");
    }
    Ok(json!({
        "demat": a.demat, "boid": &a.demat[8..],
        "accountNumber": bank.number, "customerId": bank.customer_id,
        "accountBranchId": bank.branch_id, "accountTypeId": bank.type_id,
        "appliedKitta": quantity.to_string(), "crnNumber": a.crn,
        "transactionPIN": a.transaction_pin, "companyShareId": id.to_string(),
        "bankId": bank.bank_id.to_string()
    }))
}

pub fn apply(
    account: &Account,
    bank: &BankAccount,
    id: i64,
    quantity: u64,
    base: &str,
    auth: &api::AuthCache,
) -> ApplyResult {
    let preflight = (|| -> Result<(Session, Value)> {
        let body = payload(account, bank, id, quantity)?;
        let session = Session::new(account, base, auth)?;
        let issue = session
            .issues()?
            .into_iter()
            .find(|i| i.id == id)
            .context("Issue is no longer available")?;
        if issue.applied {
            bail!("Already applied / edit only");
        }
        session.eligible(id, account)?;
        session.details(id)?.validate(quantity)?;
        let banks = session.banks()?;
        if !banks.iter().any(|b| {
            b.bank_id == bank.bank_id
                && b.customer_id == bank.customer_id
                && b.number == bank.number
                && b.branch_id == bank.branch_id
                && b.type_id == bank.type_id
        }) {
            bail!("Selected bank details changed; refresh before applying");
        }
        Ok((session, body))
    })();
    let (session, body) = match preflight {
        Ok(v) => v,
        Err(e) => return ApplyResult::Rejected(e.to_string()),
    };
    // Never retry this POST: a lost response may still mean the application succeeded.
    let res = match session.auth.send(
        account,
        &session.base,
        session
            .client
            .post(format!(
                "{}/meroShare/applicantForm/share/apply",
                session.base
            ))
            .json(&body),
        false,
    ) {
        Ok(res) => res,
        Err(_) => return ApplyResult::Unknown,
    };
    let http = res.status();
    if http.is_client_error() {
        return ApplyResult::Rejected(format!("Application rejected: HTTP {http}"));
    }
    if !http.is_success() {
        return ApplyResult::Unknown;
    }
    match res.json::<Value>() {
        Ok(v) if v["status"] == "CREATED" && v["statusCode"] == 201 => ApplyResult::Success,
        Ok(v)
            if v["statusCode"]
                .as_u64()
                .is_some_and(|c| (400..500).contains(&c)) =>
        {
            ApplyResult::Rejected(format!("Application rejected (code {})", v["statusCode"]))
        }
        _ => ApplyResult::Unknown,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpListener;
    use std::thread::{self, JoinHandle};
    use std::time::Instant;

    fn issue(applied: bool) -> Value {
        let mut v = json!({"companyShareId":794,"scrip":"TEST","companyName":"Test Company",
            "shareTypeName":"IPO","subGroup":"For General Public",
            "issueOpenDate":"Sep 7, 2026 9:00:00 AM","issueCloseDate":"Sep 11, 2026 5:00:00 PM"});
        if applied {
            v["action"] = json!("edit");
        }
        v
    }

    pub fn details_json() -> Value {
        json!({"companyShareId":794,"minUnit":10,"maxUnit":10000,"multipleOf":10,
            "sharePerUnit":100.0,"clientName":"Test Capital","shareGroupName":"Ordinary Shares"})
    }

    pub fn test_issue() -> Issue {
        Issue::parse(&issue(false)).unwrap()
    }

    pub fn test_details() -> Details {
        Details::parse(details_json(), 794).unwrap()
    }

    pub fn test_bank() -> BankAccount {
        BankAccount {
            bank_id: 44,
            customer_id: 500,
            branch_id: 3456,
            type_id: 1,
            number: "0000123456789".into(),
            label: "Test bank ••••6789".into(),
        }
    }

    type Request = (String, Value);
    type Reply = (&'static str, u16, Option<Value>);

    pub fn mock(replies: Vec<Reply>) -> (String, JoinHandle<Vec<Request>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let handle = thread::spawn(move || {
            let mut requests = Vec::new();
            for (expected, status, body) in replies {
                let deadline = Instant::now() + Duration::from_secs(5);
                let mut stream = loop {
                    match listener.accept() {
                        Ok((s, _)) => break s,
                        Err(e)
                            if e.kind() == std::io::ErrorKind::WouldBlock
                                && Instant::now() < deadline =>
                        {
                            thread::sleep(Duration::from_millis(5));
                        }
                        Err(e) => panic!("Missing request {expected}: {e}"),
                    }
                };
                stream
                    .set_read_timeout(Some(Duration::from_secs(5)))
                    .unwrap();
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut line = String::new();
                reader.read_line(&mut line).unwrap();
                let first = line.trim().strip_suffix(" HTTP/1.1").unwrap().to_string();
                assert_eq!(first, expected);
                let mut size = 0;
                let mut authorized = false;
                let mut login_authorization = false;
                let mut origin = false;
                let mut no_cache = false;
                loop {
                    line.clear();
                    reader.read_line(&mut line).unwrap();
                    if line == "\r\n" {
                        break;
                    }
                    if let Some((key, value)) = line.split_once(':') {
                        if key.eq_ignore_ascii_case("content-length") {
                            size = value.trim().parse().unwrap();
                        }
                        if key.eq_ignore_ascii_case("authorization") {
                            authorized = value.trim() == "test-token";
                            login_authorization = value.trim() == "null";
                        }
                        if key.eq_ignore_ascii_case("origin") {
                            origin = value.trim() == "https://meroshare.cdsc.com.np";
                        }
                        if key.eq_ignore_ascii_case("cache-control") {
                            no_cache = value.trim() == "no-cache";
                        }
                    }
                }
                assert!(expected.contains("/auth/") || authorized);
                if expected.contains("/auth/") {
                    assert!(login_authorization && origin && no_cache);
                }
                let mut payload = vec![0; size];
                reader.read_exact(&mut payload).unwrap();
                requests.push((
                    first,
                    if size == 0 {
                        Value::Null
                    } else {
                        serde_json::from_slice(&payload).unwrap()
                    },
                ));
                if let Some(body) = body {
                    let body = body.to_string();
                    write!(stream, "HTTP/1.1 {status} Test\r\nContent-Type: application/json\r\nAuthorization: test-token\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len()).unwrap();
                }
            }
            requests
        });
        (base, handle)
    }

    pub fn login_reply() -> Reply {
        ("POST /meroShare/auth/", 200, Some(json!({})))
    }
    fn list_reply(applied: bool) -> Reply {
        (
            "POST /meroShare/companyShare/applicableIssue/",
            200,
            Some(json!({"object":[issue(applied)],"totalCount":0})),
        )
    }
    fn detail_reply() -> Reply {
        ("GET /meroShare/active/794", 200, Some(details_json()))
    }
    fn eligibility_reply() -> Reply {
        (
            "GET /meroShare/applicantForm/customerType/794/1301000001234567",
            200,
            Some(json!({"status":"ACCEPTED","statusCode":202,"message":"Customer can apply."})),
        )
    }
    fn bank_replies() -> Vec<Reply> {
        vec![
            (
                "GET /meroShare/bank/",
                200,
                Some(json!([{"id":44,"name":"Test Bank"}])),
            ),
            (
                "GET /meroShare/bank/44",
                200,
                Some(
                    json!([{"accountBranchId":3456,"accountNumber":"0000123456789","accountTypeId":1,"id":500}]),
                ),
            ),
        ]
    }
    fn preflight_replies() -> Vec<Reply> {
        let mut replies = vec![
            login_reply(),
            list_reply(false),
            eligibility_reply(),
            detail_reply(),
        ];
        replies.extend(bank_replies());
        replies
    }

    pub fn batch_mock() -> (String, JoinHandle<Vec<Request>>) {
        let mut replies = preflight_replies();
        replies.push((
            "POST /meroShare/applicantForm/share/apply",
            200,
            Some(json!({"status":"CREATED","statusCode":201})),
        ));
        let mut second = preflight_replies();
        second[2].0 = "GET /meroShare/applicantForm/customerType/794/1301000001234568";
        replies.extend(second);
        replies.push((
            "POST /meroShare/applicantForm/share/apply",
            400,
            Some(json!({"statusCode":400})),
        ));
        mock(replies)
    }

    #[test]
    fn discover_prepare_apply_uses_each_endpoint_and_exact_field_types() {
        let mut replies = vec![
            login_reply(),
            (
                "POST /meroShareView/myPortfolio/",
                200,
                Some(json!({"meroShareMyPortfolio":[]})),
            ),
            (
                "GET /meroShare/ownDetail/",
                200,
                Some(json!({"email":"test@example.invalid"})),
            ),
            list_reply(false),
            list_reply(false),
            detail_reply(),
            eligibility_reply(),
        ];
        replies.extend(bank_replies());
        replies.extend(preflight_replies().into_iter().skip(1));
        replies.push((
            "POST /meroShare/applicantForm/share/apply",
            200,
            Some(json!({"status":"CREATED","statusCode":201})),
        ));
        let (base, server) = mock(replies);
        let account = crate::db::tests::account();
        let auth = api::AuthCache::default();
        api::get_portfolio(&auth, &account, &base).unwrap();
        api::get_own_detail(&auth, &account, &base).unwrap();
        let catalog = discover(std::slice::from_ref(&account), &base, &auth.clone());
        assert!(catalog.errors.is_empty());
        assert_eq!(catalog.issues.len(), 1); // totalCount: 0 must not discard issues.
        let prepared = prepare(account.clone(), 794, &base, &auth.clone());
        assert!(prepared.ready());
        assert_eq!(prepared.banks[0].label, "Test Bank ••••6789 ()");
        assert!(matches!(
            apply(&account, &prepared.banks[0], 794, 10, &base, &auth.clone()),
            ApplyResult::Success
        ));
        let requests = server.join().unwrap();
        assert_eq!(requests[0].1["username"], "01234567");
        assert_eq!(
            requests
                .iter()
                .filter(|(path, _)| path.ends_with("/auth/"))
                .count(),
            1
        );
        assert_eq!(
            requests[3].1["searchRoleViewConstants"],
            "VIEW_APPLICABLE_SHARE"
        );
        let payload = &requests.last().unwrap().1;
        assert_eq!(
            *payload,
            json!({"demat":"1301000001234567","boid":"01234567",
            "accountNumber":"0000123456789","customerId":500,"accountBranchId":3456,"accountTypeId":1,
            "appliedKitta":"10","crnNumber":"test-crn","transactionPIN":"1234","companyShareId":"794","bankId":"44"})
        );
    }

    #[test]
    fn applied_counts_combine_accounts_without_counting_duplicate_demats() {
        let mut first = crate::db::tests::account();
        first.id = 1;
        let mut second = first.clone();
        second.id = 2;
        second.username = "01234568".into();
        second.demat = "1301000001234568".into();
        let mut failed = first.clone();
        failed.id = 3;
        failed.username = "01234569".into();
        failed.demat = "1301000001234569".into();
        let (base, server) = mock(vec![
            login_reply(),
            list_reply(true),
            login_reply(),
            list_reply(false),
            ("POST /meroShare/auth/", 401, Some(json!({}))),
        ]);
        let catalog = discover(
            &[first.clone(), second, first.clone(), failed],
            &base,
            &api::AuthCache::default(),
        );
        assert_eq!(catalog.issues.len(), 1);
        assert_eq!(
            catalog.issues[0].applied_accounts,
            HashSet::from([first.demat])
        );
        assert_eq!(catalog.errors.len(), 1);
        assert_eq!(server.join().unwrap().len(), 5);
    }

    #[test]
    fn already_applied_accounts_still_show_their_bank() {
        let mut replies = vec![login_reply(), list_reply(true), detail_reply()];
        replies.extend(bank_replies());
        let (base, server) = mock(replies);
        let prepared = prepare(
            crate::db::tests::account(),
            794,
            &base,
            &api::AuthCache::default(),
        );
        assert!(matches!(prepared.state, ApplicationState::Skipped(_)));
        assert_eq!(prepared.banks.len(), 1);
        assert!(prepared.banks[0].label.contains("Test Bank"));
        assert_eq!(server.join().unwrap().len(), 5);
    }

    #[test]
    fn pagination_does_not_trust_total_count() {
        let rows = (1..=100)
            .map(|id| {
                let mut v = issue(false);
                v["companyShareId"] = json!(id);
                v
            })
            .collect::<Vec<_>>();
        let (base, server) = mock(vec![
            login_reply(),
            (
                "POST /meroShare/companyShare/applicableIssue/",
                200,
                Some(json!({"object": rows,"totalCount":0})),
            ),
            list_reply(false),
        ]);
        let catalog = discover(
            &[crate::db::tests::account()],
            &base,
            &api::AuthCache::default(),
        );
        assert_eq!(catalog.issues.len(), 101);
        assert!(catalog.errors.is_empty());
        assert_eq!(server.join().unwrap()[2].1["page"], 2);
    }

    #[test]
    fn already_applied_and_invalid_quantity_never_submit() {
        let account = crate::db::tests::account();
        let (base, server) = mock(vec![login_reply(), list_reply(true)]);
        assert!(matches!(
            apply(
                &account,
                &test_bank(),
                794,
                10,
                &base,
                &api::AuthCache::default()
            ),
            ApplyResult::Rejected(_)
        ));
        assert_eq!(server.join().unwrap().len(), 2);
        let (base, server) = mock(vec![
            login_reply(),
            list_reply(false),
            eligibility_reply(),
            detail_reply(),
        ]);
        assert!(matches!(
            apply(
                &account,
                &test_bank(),
                794,
                11,
                &base,
                &api::AuthCache::default()
            ),
            ApplyResult::Rejected(_)
        ));
        assert_eq!(server.join().unwrap().len(), 4);
    }

    #[test]
    fn ineligible_accounts_show_banks_without_submitting() {
        let mut denied = eligibility_reply();
        denied.2 = Some(json!({"status":"REJECTED","statusCode":400}));
        let mut replies = vec![login_reply(), list_reply(false), detail_reply(), denied];
        replies.extend(bank_replies());
        let (base, server) = mock(replies);
        let prepared = prepare(
            crate::db::tests::account(),
            794,
            &base,
            &api::AuthCache::default(),
        );
        assert!(matches!(prepared.state, ApplicationState::Skipped(_)));
        assert_eq!(prepared.banks.len(), 1);
        assert_eq!(prepared.bank_selected, Some(0));
        assert_eq!(server.join().unwrap().len(), 6);
    }

    #[test]
    fn ambiguous_submission_responses_are_never_retried() {
        for (http, body, rejected) in [
            (500, Some(json!({})), false),
            (200, Some(json!({"message":"Unexpected response"})), false),
            (200, None, false),
            (400, Some(json!({"status":"BAD_REQUEST"})), true),
            (401, Some(json!({"status":"UNAUTHORIZED"})), true),
            (200, Some(json!({"statusCode":400})), true),
        ] {
            let mut replies = preflight_replies();
            replies.push(("POST /meroShare/applicantForm/share/apply", http, body));
            let (base, server) = mock(replies);
            let result = apply(
                &crate::db::tests::account(),
                &test_bank(),
                794,
                10,
                &base,
                &api::AuthCache::default(),
            );
            if rejected {
                assert!(matches!(result, ApplyResult::Rejected(_)));
            } else {
                assert!(matches!(result, ApplyResult::Unknown));
            }
            let requests = server.join().unwrap();
            assert_eq!(
                requests
                    .iter()
                    .filter(|(path, _)| path.ends_with("/share/apply"))
                    .count(),
                1
            );
        }
    }

    #[test]
    fn validates_limits_and_required_fields() {
        let d = test_details();
        for n in [0, 9, 11, 10001] {
            assert!(d.validate(n).is_err());
        }
        for n in [10, 20, 10000] {
            d.validate(n).unwrap();
        }
        let mut invalid = details_json();
        invalid["multipleOf"] = json!(0);
        assert!(Details::parse(invalid, 794).is_err());
        assert!(Details::parse(details_json(), 123).is_err());
        assert!(Issue::parse(&json!({})).is_err());
        let mut account = crate::db::tests::account();
        account.demat = "bad".into();
        assert!(payload(&account, &test_bank(), 794, 10).is_err());
    }
}
