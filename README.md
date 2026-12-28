# AccountDeck

Lists your AWS, GCP and GitHub accounts in the terminal and runs the login command for the one you pick.
If you pick a GitHub account that is already logged in, it becomes the active account.

## Install

Requires bash, [fzf](https://github.com/junegunn/fzf), and the CLIs of the services you use (`aws`, `gcloud`, `gh`).

```bash
git clone https://github.com/asriel-dev-apps/account-deck.git
cd account-deck
mkdir -p ~/.local/bin
ln -s "$PWD/bin/acct" ~/.local/bin/acct
```

`~/.local/bin` must be in your `PATH`.

## Commands

| Command | Action |
|---|---|
| `acct` | Pick an account. Click or press Enter to run, Esc to cancel |
| `acct gcp` | Open the list filtered by "gcp" |
| `acct -l` | Print the list and exit |
| `acct -h` | Show help |
