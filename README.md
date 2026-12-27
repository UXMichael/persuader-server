# persuader-server

Central configuration for the persuader tools ([persuader](https://github.com/UXMichael/persuader) and
[persuader-workbench](https://github.com/UXMichael/persuader-workbench)). Users sign in with an account they already
have and keep environment profiles here, for example one for planning and one for software development with its MCP
servers. Administrators manage the users and their profiles.

- **Server** with a JSON interface and a web interface, in German and English
- **Desktop app** for Windows, macOS (Apple Silicon) and Linux with the same interface
- **Sign-in** with GitHub, GitLab, Google and Keycloak
- **Several servers** with the same PostgreSQL database act as one

The command line version and the workbench do not read profiles from the server yet. `crates/persuader-client` has
the sign-in and the requests for them.

## Try it

Needs Rust 1.94+, Node.js 22+, pnpm and Docker. On Windows use `copy` instead of `cp`.

```sh
git submodule update --init
cp .env.example .env
docker compose up -d --wait     # PostgreSQL and Keycloak
pnpm install
pnpm --dir web build
cargo run
```

Open http://localhost:8420 and continue with Keycloak:

| User | Password | |
|---|---|---|
| `admin` | `admin` | administrator, because `.env` names the email address |
| `anna` | `anna` | waits until the administrator activates the account on the page "Users" |

The admin console of Keycloak is at http://localhost:8081 (`admin`/`admin`). `docker compose down` stops both and
keeps the database, `docker compose down -v` deletes it. These passwords are public: never make this Keycloak
reachable from outside.

The desktop app: `pnpm --dir desktop tauri dev`, installer with `pnpm --dir desktop tauri build`. Enter
`http://localhost:8420` there; the sign-in happens in the browser. On Linux it needs `libwebkit2gtk-4.1-dev
libgtk-3-dev librsvg2-dev`.

While working on the interface, `pnpm --dir web dev` serves it at http://localhost:5180 and passes requests on to the
server. Set `PERSUADER_SERVER_PUBLIC_URL=http://localhost:5180` for that.

## Sign-in with GitHub, GitLab and Google

All three are turned on. They work as soon as you have registered the server there and entered client id and secret
in `.env`; until then the sign-in page shows them as not set up.

| Provider | Register at | Callback address | Variables |
|---|---|---|---|
| GitHub | [Settings → Developer settings → OAuth Apps](https://github.com/settings/developers) | `<public URL>/auth/callback/github` | `PERSUADER_SERVER_GITHUB_CLIENT_ID`, `..._CLIENT_SECRET` |
| GitLab | [Preferences → Applications](https://gitlab.com/-/user_settings/applications), scopes `openid`, `email`, `profile`, "Confidential" | `<public URL>/auth/callback/gitlab` | `PERSUADER_SERVER_GITLAB_CLIENT_ID`, `..._CLIENT_SECRET` |
| Google | [Google Cloud → Credentials](https://console.cloud.google.com/apis/credentials), OAuth client of type "Web application" | `<public URL>/auth/callback/google` | `PERSUADER_SERVER_GOOGLE_CLIENT_ID`, `..._CLIENT_SECRET` |

For testing, `http://localhost:8420` works as public URL with all three.

Whoever signs in for the first time waits for an administrator. Administrators from the start are the email addresses
in `PERSUADER_SERVER_ADMINS`, if the provider has confirmed them. GitLab passes on an address only when it is public
in the GitLab profile. One user can connect several providers on the page "Account".

## Options

As environment variable, in `.env` or on the command line (`--listen`, ...); `cargo run -- --help` lists all.

| Variable | Default | |
|---|---|---|
| `PERSUADER_SERVER_DATABASE_URL` | | PostgreSQL database |
| `PERSUADER_SERVER_LISTEN` | `127.0.0.1:8420` | address and port |
| `PERSUADER_SERVER_PUBLIC_URL` | `http://localhost:8420` | address in the browser, without a path |
| `PERSUADER_SERVER_ADMINS` | | email addresses of administrators, separated by commas |
| `PERSUADER_SERVER_WEB_DIR` | `web/dist` | the built web interface |
| `PERSUADER_SERVER_GITHUB`, `_GITLAB`, `_GOOGLE` | `true` | offer this provider |
| `PERSUADER_SERVER_KEYCLOAK` | `false` | offer Keycloak |
| `..._URL` of a provider | public address | your own GitLab, GitHub Enterprise or Keycloak realm |
| `..._CLIENT_ID`, `..._CLIENT_SECRET` of a provider | | what the provider gave you; the secret only as a variable |

## Behind a proxy and with several servers

The server speaks HTTP; a proxy in front brings HTTPS. With Caddy:

```
persuader.example.com {
    reverse_proxy localhost:8420 localhost:8421 {
        health_uri /health
    }
}
```

Set `PERSUADER_SERVER_PUBLIC_URL=https://persuader.example.com` for every server and register the callback addresses
with it. All servers use the same database, which also holds the sessions, so every server can answer every request
and a user stays signed in when one fails. For protection against a failure of the database, run PostgreSQL
with replication. To try two servers on one computer:

```sh
cargo run -- --listen 127.0.0.1:8421 --public-url http://localhost:8421
```

## License

Copyright 2026 UXMichael. Licensed under the [Apache License, Version 2.0](LICENSE).
