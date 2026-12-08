# meroshare-tui

A terminal UI (TUI) for managing multiple MeroShare accounts, viewing portfolio holdings, and checking or applying to open share issues.

## Prerequisites

- [Rust](https://www.rust-lang.org/tools/install) toolchain (Cargo, Rust 2021 edition)
- A MeroShare API base URL (`BASE_URL`)

## Running the App

`BASE_URL` must be set and non-empty in your environment. The app appends API paths such as `/meroShare/auth/` and `/meroShareView/myPortfolio/` directly to `BASE_URL` (trailing slashes are trimmed).

Run in development mode:

```bash
BASE_URL="https://your-meroshare-api-base-url" cargo run
```

Or build and run the release binary:

```bash
cargo build --release
BASE_URL="https://your-meroshare-api-base-url" ./target/release/meroshare-tui
```

You can also export `BASE_URL` in your shell session before running:

```bash
export BASE_URL="https://your-meroshare-api-base-url"
cargo run
```

## Storage

Account details and share application attempts are stored locally in a SQLite database at:

```text
~/.config/meroshare-tui/accounts.db
```

On Unix systems, the database file is created with `0600` permissions.

## Usage & Keybindings

The interface has three tabs: **Dashboard**, **Accounts**, and **Issues**.

### General

| Key | Action |
| --- | --- |
| `Tab` / `Shift+Tab` | Switch between tabs |
| `j` / `k` or `↓` / `↑` | Move selection (mouse scroll also supported) |
| `r` | Refresh current view (auto-refreshes every 30s when idle) |
| `s` | Toggle hiding/masking amounts |
| `q` / `Ctrl+c` / `Ctrl+q` | Quit |

### Dashboard Tab

| Key | Action |
| --- | --- |
| `Enter` / `l` | Open holdings detail view for the selected account |
| `Esc` / `q` / `Enter` / `h` | Close holdings detail view |

### Accounts Tab

| Key | Action |
| --- | --- |
| `a` | Add a new account (`Client ID`, `Username`, `Password`, `CRN`, 4-digit `MPIN`) |
| `e` | Edit the selected account (for example, to set or update `CRN` and `MPIN`) |
| `d` | Delete the selected account (`y` to confirm, `n` / `Esc` to cancel) |

Inside the account form, use `Tab` / `↓` and `Shift+Tab` / `↑` to move between fields, `Enter` to verify and save, and `Esc` to cancel.

### Issues Tab

| Key | Action |
| --- | --- |
| `Enter` / `l` | Open the selected issue and check account eligibility |
| `b` | Cycle the bank for the selected `Ready` applicant |
| `a` | Open the quantity dialog to apply across all `Ready` accounts (`Enter` to submit, `Esc` to cancel) |
| `Esc` / `q` / `Enter` / `h` | Close the issue detail view |

## Development

Run the test suite with:

```bash
cargo test
```
