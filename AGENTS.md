# Persuader Server
Zentralisierte Server zur Konfiguration der Persuader Werkzeug reihe.
Es sollen nutzer verwaltet werden können. Auch zentralisierte Umegebungsprofile pro Nutzer.
EIn Nutzer kann zum Beispiel ein Profil haben welches nur zur Projektplanung ist. Und ein Profil zur Softwareentwicklung welches zum Beispiel MCP Tools beeinhaltet und Git / Gitlab / github werkzeuge. In den Persuader Werkzeugen können mehrere Persuader Server hinterlegt sein welche bei einem eingeloggten Nutzer sich die Profile vom Persuader Server holt.
Zur Ausfallsicherheit können mehrere persuader server laufen. Diese dürfen sich nicht stören. Entschieden (2026-12-27): Alle Server nutzen dieselbe Datenbank und sprechen nicht direkt miteinander. Die Datenbank kann PostgreSQL, MariaDB, SQL Server oder Oracle sein.

# Development
Zum entwickeln wird ein Keycloak als docker container verwendet.

`docker compose up -d --wait` starts it together with PostgreSQL and Mailpit, which receives its mails. README.md says how to run everything.

# Guidance for agents

Read first how the parts work together: [docs/server.md](docs/server.md) for the server, [docs/architecture.md](docs/architecture.md)
for which program has which task. Keep both true when you change what they describe.

## Layout

```
src/                  the server (axum)
  main.rs             start, router, headers
  config.rs           options: command line, PERSUADER_SERVER_* or .env; client secrets never on the command line
  settings.rs         what all servers share, saved in the database by the setup; client secrets are encrypted
  setup/              `persuader-server setup`: installs a server with a page in the browser (web/src/setup)
  auth/mod.rs         sign-in at a provider and the way back; oidc.rs (GitLab, Google, Keycloak, Entra ID), github.rs (OAuth 2.0),
                      session.rs (who sends a request: `Caller`, `Active`, `Admin`), device.rs (sign-in of tools),
                      proof.rs (device keys: checks the signature of a request, DPoP)
  api.rs              JSON interface below /api/v1
  profiles.rs         checks a profile against the config schema of persuader
  extensions.rs       extensions that are offered to the tools; read by core/crates/persuader-extensions, never run
  live.rs             tells clients at once what has changed: WebSocket `/api/v1/live`
  plugins/            plugins of the server, WebAssembly components that can refuse what users save: mod.rs (events, upload),
                      runtime.rs (Wasmtime); their interface is wit/plugin.wit, an example in examples/wip-limit
  knowledge/          topics with documents and their search: mod.rs (search, computing vectors), api.rs, text.rs (documents
                      to passages), words.rs (keywords, BM25), embeddings.rs (embedding model), index.rs (LanceDB)
  projects.rs         teams, projects, boards and work items: who may see and change what (`Rights`)
  attachments.rs      files at work items, and their text in pieces for agents
  pm2.rs              PM²: roles and their rights, statuses, phase gates, documents; no database
  milestones.rs       requests for the milestones of projects
  workflows.rs        workflows of agents, their versions and runs; the server runs nothing
  runners.rs          programs that work off runs: their keys, the queue, questions to the user (store/runners.rs)
  schedules.rs        starts workflows at set times: queues a run for a runner (store/schedules.rs)
  units.rs            requests for portfolios, programmes, roles, steps, documents and decisions
  db/                 one interface to PostgreSQL, MariaDB, SQL Server and Oracle; migrate.rs applies migrations/
  backup.rs           saves the database to a file and reads it back, also into another kind of database
  update.rs           `persuader-server update`; loads what .github/workflows/release.yml publishes
  system.rs, web.rs   page "System" with the servers that run; the web interface from a folder or in the program
  store.rs, store/    all SQL, written once for all databases
  tests.rs            whole requests, each test with a database of its own
crates/persuader-adk/  the agent on ADK-Rust that runs inside of a program, for the workbench, workflows and the runner: session.rs a chat,
                      talk.rs one answer, chat.rs a model without agent and tools, gate.rs each tool call (rules, questions), tools/, model.rs, mcp.rs, team.rs and board.rs (AI
                      Teams on local boards), profiles.rs, extensions.rs, memory.rs (notes), documents.rs (search in documents)
crates/persuader-agent/
                      starts it and speaks the client side of ACP with it; `fake.rs` stands in for it in tests (feature `fake`)
crates/persuader-client/
                      for every persuader tool: sign-in through the browser, `servers.json` with the servers, their tokens
                      in the keychain, device keys, requests
crates/persuader-library/
                      what the clients show of the model library: sources of models, what they offer, prices, and changes to them
crates/persuader-package/
                      files of an extension on the way between server and tools; both check the paths with it
crates/persuader-runs/
                      runs workflows, for the workbench and other programs; the server itself runs nothing: engine.rs along the
                      lines with adk-graph, steps.rs an agent per step, tools.rs the boards of the project for an
                      agent, pictures.rs attachments it can look at, places.rs and worktrees.rs Git worktrees, trial.rs tries a workflow out without agents,
                      draft.rs (+ draft.txt, its prompt) lets a model propose one, run.rs a run and its file, store.rs all runs on a computer, source.rs requests to the server, claims/ works off runs that wait on a server (job.rs one run from the claim to the
                      end, computer.rs the computer of a user as a runner for them alone). What a program has of its
                      own comes through `Surroundings`
crates/persuader-runner/
                      the program `persuader-runner`: takes runs from a server and works them off with `claims/` of
                      persuader-runs; home.rs what its agents can reach, checkout.rs the repository
                      of a project and the branch of a run
crates/persuader-workflows/
                      the format of agents, workflows, runs and forms (form.rs) with its checks: `faults` (cannot be saved) and `gaps` (cannot
                      run yet); the workbench runs workflows with it
desktop/              Tauri app: web/ in a window; its Rust side holds the token and sends the requests
web/                  React interface for browser and desktop app; api.ts has all calls, locales/ its texts (DE, EN),
                      kinds.tsx the color and icon of each kind of thing.
                      Portfolios, projects, teams, boards and runs of workflows are pages of workbench/packages/projects
docker/keycloak/      test realm, imported by compose.yaml
docker/runner/        image of the runner
docker/caddy/         HTTPS and a public address for tests, used by compose.public.yaml
core/                 submodule persuader: config schema, crates/persuader-config, persuader-extensions and
                      persuader-knowledge (LanceDB)
workbench/            submodule persuader-workbench: the component library packages/glut and the pages packages/projects
```

## Commands

```sh
docker compose up -d --wait         # PostgreSQL and Keycloak, needed for the tests of the server
cargo test                          # server and client; DATABASE_URL comes from .env
docker compose -f compose.databases.yaml up -d --wait   # the other databases; README.md has their DATABASE_URL
cargo test -- --ignored             # sign-in through the real Keycloak
cargo test -p persuader-server-desktop      # needs the Tauri libraries on Linux
cargo clippy --workspace --all-targets
cd web && pnpm typecheck && pnpm test && pnpm build
```

## Rules

- **Never change files in `core/` or `workbench/`.** Change them in their repositories, then move the submodule.
- Several servers run at the same time: keep nothing in memory that another server needs. Changes to the schema
  are new files in `migrations/`; the previous version must be able to work with it while servers are updated.
- The LanceDB files of a server are only a copy of the table `embeddings`. What a search finds is read from the shared
  database, so rights and deletions count at once. `Store::topics` alone decides who may read a topic.
- A plugin gets no files, network, programs, variables or database, and can only refuse. One that fails refuses, too.
  Only administrators upload them and turn them on. Which are active is read from the database for each check, never
  from memory. A released version of `wit/plugin.wit` never changes; a new one is offered beside it. A new way to save
  what an event is about has to ask `Plugins::check`. Take each `48.0.x` of Wasmtime, here and in persuader.
- `Store::extensions` alone decides who may get an extension.
- SQL has to work with every database: read the top of `src/db/mod.rs`, and run the tests with all four when you
  change SQL or migrations. SQL Server allows only one path of `ON DELETE CASCADE` from one table to another.
- `backup.rs` reads tables and columns from the migrations: write each column as `name {type} ...` on a line of its
  own, new ones as `ALTER TABLE name ADD column {type}`. Migrations only add, and never fill a table with rows.
  A table that refers to itself does so with one column, `name {uuid} REFERENCES table (id)`.
- An update starts only on the computer of the server, never through the interface.
- A release is a pushed tag `X.Y.Z` (no `v`) of the commit with that version in `Cargo.toml`. Do not rename the
  archives: servers that are installed look for these names.
- A new migration is a file in `migrations/` and a line in `MIGRATIONS` (`src/db/migrate.rs`). Released ones never
  change.
- Interface: use Glut. A new component that is useful elsewhere goes into `packages/glut` of persuader-workbench,
  with stories. Texts are only in `web/src/locales/`, in both languages.
- Each kind of thing (profile, project, topic, ...) has its own color and icon, from `web/src/kinds.tsx` only. Red, amber and
  green are for states and priorities. The shape of a button is its `purpose`, see `workbench/packages/glut/README.md`.
- The skill `modern-web-guidance` (`.claude/skills/`, by Google Chrome) helps with HTML, CSS and browser APIs. Glut and
  the rules here come first: what it suggests becomes part of a Glut component with its tokens, without new
  dependencies or polyfills. The pages run in WebView2, WKWebView and WebKitGTK of the desktop app and in any browser, so
  use what is not "Baseline Widely available" only with a fallback. Never edit its files; `npx skills update -p` updates
  them. `.mwgrc` keeps its telemetry off, which would send the search words to Google.
- The pages for portfolios, projects, teams and boards belong to `packages/projects` of persuader-workbench, which
  shows them, too. Change its `api.ts` together with the interface here, and keep the interface compatible: a
  workbench can be older or newer than the server.
- What a role may do is decided in `src/pm2.rs` only; the interface shows what the answers allow.
- The workbench pins `crates/persuader-workflows` at a commit, and old workflows stay saved: new parts of the format get a
  default, and what older tools would misread counts up `FORMAT`. `packages/projects/src/workflows.ts` of
  persuader-workbench has the same checks for the drawing.
- `crates/persuader-runs` starts MCP servers only as the user has allowed their exact definition (`check_allowed`), and
  answers no question of an agent. Agents reach the project only through `tools.rs`: an MCP server on 127.0.0.1 for one
  step, with a token of its own. The token of the server never goes there. There is no tool to delete, and "Done" and
  "reached" stay with the user. Removing a worktree never loses uncommitted work without the token of the state the user
  has seen.
- A run on a runner belongs to it only while it is leased. Whatever changes its row in `workflow_jobs` locks that row first
  (`lock` in `src/store/runners.rs`), and each claim makes a new token, so a runner that has lost the run cannot write.
- A computer of a user (`runners.user_id`) gets only runs that this user has started for just this one, and only with their sign-in
  (`Claimant::Computer`). Runs for a runner never go to a computer, nor the other way round.
- A schedule starts runs while nobody watches, with the rights of its user: it keeps the workflow as this user has seen it, only they
  change it, and their rights are checked at each time. `pass_schedule` moves the time and queues the run in one transaction.
- The token of a run has the rights of its user in one project, and opens only `RUN_REQUESTS` in `src/auth/session.rs`. Add
  nothing there that deletes, answers questions or reaches beyond the project. What only people decide asks
  `Caller::is_person`.
- Neither the server, a runner nor the workbench may need the command line tool persuader: nothing here builds, packs or starts it. Only
  crates and the config schema come from `core/`. [docs/architecture.md](docs/architecture.md) says who does what.
- A model that proposes a workflow (`draft.rs` of persuader-runs) reads what others have written: it gets no tool, and its proposal
  counts only once the user has taken it over.
- Every tool call of an agent goes through `Gate` in `crates/persuader-adk/src/gate.rs`. What it reads from a project can only make the
  rules stricter. What an extension would check with a hook asks the user instead, because hooks do not run here.
- Whoever starts a run on a runner does not operate it. What reaches its computer is missing for the agent, never only
  asked (`Options` in `crates/persuader-runner/src/home.rs`): a new tool or option of `persuader-adk` is off by default. The runner keeps nothing that the server does not have.
- The result of a run with files is a branch: the runner never merges and never pushes with force, and pushes before the
  server hears that a step is done. What the repository holds comes from others: the agent gets its config only from
  the operator (`project_config: false`, `rules` in `home.rs`), links are written as plain files, and files are edited only with its tools
  (`FILES`), never with edits in answers. The token for Git stays out of command lines, files and the agent.
- No prompt may begin with `/`: the agent would run it as its command, without a question (`prompt` in `engine.rs`).
- What a run has done is kept in the format of `persuader-workflows`, never in that of adk-graph, which stays pinned.
- The workbench pins all crates of this repository at one commit.
- A form (`crates/persuader-workflows/src/form.rs`) is written by an agent: new parts need no link, picture, button or covered
  field, and all texts are shown as plain text. `Form::accept` checks each answer, in the client and on the server. An answer
  is information and never allows a tool call.
- Attachments can be long: agents get them in pieces, pictures made smaller. Never put the whole of one into a prompt.
- Definitions of agents and workflows hold no secrets, only names of environment variables. A tool asks its user before it
  runs the MCP servers they name.
- `work_items.agent` is a name such as "Claude", never an account, and gives no rights. A work item has an assignee or an
  agent, not both.
- `ProjectAccess` of an agent says which tools the workbench gives it, no more: the server only knows the user behind a
  request, and decides by their rights.
- `work_item_links.before_board_id` and `before_number` have no foreign key either: read links only through `Store::links`.
- `work_items.milestone_id` has no foreign key (SQL Server): read it only through a join with `milestones`.
- `units` has a row for a project or the organisation only once somebody needs it (`lock` in `src/store/units.rs`).
- Secrets: tokens, codes and states are stored as hashes. Never log them. Profiles hold no API keys. No secret on
  the command line.
- Tools connect with HTTPS and TLS 1.3 only, without HTTPS only to `localhost`. A token `<random>.<thumbprint>` is
  bound to a device key: never accept it without a proof, whatever the options say.
- What `docker/caddy/Caddyfile` passes on is reachable from the internet: never the admin console, Mailpit or the
  database. `compose.public.yaml` has no default passwords.
- `persuader-server setup` listens on 127.0.0.1 only, answers nobody without its key, and changes nothing before the
  last step. `SECRET_KEY` never goes into the database, a log or an answer. Options of the environment win over the
  settings in the database.
- Entra ID: one tenant only, and never decide anything by the email address in its tokens.
- New accounts wait for an administrator, because anybody can have an account at GitHub, GitLab or Google.
  Only an email address that the provider has confirmed can make somebody an administrator.
- Every request for a project, board or work item goes through `open_project` or `open_board`: who is in none of
  its teams gets "not found". Lanes and kinds are those of `core/crates/persuader-boards`.
- Whatever changes a board, its items or comments counts up `boards.revision` in the same transaction, before anything
  else in it. Whatever changes teams, members, units, roles, documents, projects or boards ends with `Store::commit`, or
  `Store::tell` without a transaction (`src/store.rs`). Only so clients hear of it. The messages of `src/live.rs`
  carry no contents: clients load them, which checks the rights.
- Accounts of several providers are connected only by the signed-in user, never by the email address.
- Requests with the session cookie that change something need the header `x-persuader-request`.
- A profile can name programs (MCP servers) and approval rules. A tool that uses profiles must ask its user before
  it runs what they name, as persuader does for a project's `.mcp.json`.
- Rust: edition 2024, `anyhow` with context, no `unwrap()` outside tests. Comments and docs in English.
- Commits: Conventional Commits. Semantic Versioning: keep the version equal in `Cargo.toml`, `desktop/Cargo.toml`,
  `desktop/package.json` and `web/package.json`; `crates/persuader-client` has its own.
