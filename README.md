# AccountDeck

Lists the accounts of your CLI tools in the terminal and runs the login command for the one you pick. If the account is already logged in and the service supports switching, it switches to that account.

Accounts from the last run appear at once, and each status updates as soon as it is known.

## Install

Works on macOS. Needs Rust to install.

```sh
cargo install --git https://github.com/asriel-dev-apps/account-deck.git
```

## Commands

| Command | Action |
| --- | --- |
| `acct` | Pick an account (Enter or click to run, Esc to cancel) |
| `acct gcp` | Pick from accounts matching "gcp" |
| `acct -l` | Print accounts and exit |
| `acct add NAME LOGIN [CHECK]` | Add a service |
| `acct -h` | Show help |

## Manage accounts

Pick `+ Add / rename / remove`, the last row in the list.

- **Add**: choose a service, then sign in.
- **Rename**: Changes the AWS profile name itself. For other services, sets a display name in acct only (the account is unchanged), shown in the list as `display name (real name)`. Enter an empty name to reset. Display names are saved in `~/.config/acct/names.toml`.
- **Remove**: removes the account from this computer. The cloud account itself is not deleted.

Renaming or removing an AWS profile edits the files in `~/.aws` and saves a backup next to them.

## Services

Built-in services appear only when their CLI is installed:

AWS, GCP, GitHub, Azure, Firebase, Cloudflare, Vercel, GitLab, Heroku, Fly.io, Claude, Codex.

## Add a service

```sh
acct add Netlify 'netlify login' 'netlify api getCurrentUser >/dev/null'
```

`CHECK` is a shell command. Exit code `0` means logged in, and its first output line becomes the account name.

Services are saved in `~/.config/acct/services.toml`. A service with the same name as a built-in one replaces it, and `disabled = true` hides a service.

For several accounts, set `list` in `~/.config/acct/services.toml` to a shell command that prints one account per line as tab-separated name, detail, state (`active`, `ok`, `login`, or empty), and kind. `methods` maps each kind to the sign-in method shown in the list.

Commands get `$ACCOUNT`, `$DETAIL`, and `$KIND`. `switch` is the command for an account that is already logged in. `add`, `rename` and `remove` define the actions in the last row. See `src/services.toml` for examples.
