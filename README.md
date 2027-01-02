# persuader-server

Central configuration for the persuader tools ([persuader](https://github.com/UXMichael/persuader) and
[persuader-workbench](https://github.com/UXMichael/persuader-workbench)). Users sign in with an account they already
have and keep environment profiles here, for example one for planning and one for software development with its MCP
servers. Administrators manage the users and their profiles.

- **Server** with a JSON interface and a web interface, in German and English
- **Portfolios, programmes and projects** after PM², with its roles, phases and documents, see
  [below](#portfolios-programmes-and-projects-after-pm)
- **Teams and Kanban boards**, any number for each project, see [below](#projects-teams-and-boards)
- **Workflows of agents**, drawn by the people of a project and run by the workbench, see [below](#workflows-of-agents)
- **Desktop app** for Windows, macOS (Apple Silicon) and Linux with the same interface
- **Installer** in the browser for database, sign-in and administrator, see [below](#install)
- **Sign-in** with Keycloak, Microsoft Entra ID, GitHub, GitLab and Google
- **Plugins** in WebAssembly for rules of your own, which check what users save
- **Extensions** (MCP servers, skills, commands, agent profiles, prompts, hooks) for all users or chosen teams
- **Knowledge** in topics such as "Tax rules in Europe" that are searched separately (RAG)
- **Databases**: PostgreSQL, MariaDB, SQL Server and Oracle
- **Several servers** with the same database act as one

The command line version and the workbench do not read profiles from the server yet. `crates/persuader-client` has
the sign-in and the requests for them, also for searching the knowledge.

## Try it

Needs Rust 1.95+, Node.js 22+, pnpm and Docker. On Windows use `copy` instead of `cp`.

```sh
git submodule update --init
cp .env.example .env
docker compose up -d --wait     # PostgreSQL, Keycloak and Mailpit
pnpm install
pnpm --dir web build
cargo run
```

The first build takes several minutes, mostly for the vector database LanceDB.

Open http://localhost:8420 and continue with Keycloak:

| User | Password | |
|---|---|---|
| `admin` | `admin` | administrator, because `.env` names the email address |
| `anna` | `anna` | waits until the administrator activates the account on the page "Users" |

The admin console of Keycloak is at http://localhost:8081 (`admin`/`admin`). Its mails, for example after "Forgot
password?", arrive in Mailpit at http://localhost:8025, whatever the address; none leaves the computer. Other
programs can send to Mailpit with SMTP at `localhost:1025`, without password and encryption. persuader-server itself
sends no mails.

`docker compose down` stops everything and keeps the database, `docker compose down -v` deletes it. Keycloak reads
its realm file again after `down`. The passwords are public: make this setup reachable from outside only as
described in the next section.

The desktop app: `pnpm --dir desktop tauri dev`, installer with `pnpm --dir desktop tauri build`. Enter
`http://localhost:8420` there; the sign-in happens in the browser. On Linux it needs `libwebkit2gtk-4.1-dev
libgtk-3-dev librsvg2-dev`.

### Try the installer

Instead of copying `.env.example`, let the installer write `.env`:

```sh
docker compose up -d --wait
pnpm --dir web build
cargo run -- setup
```

Enter this for the containers of `compose.yaml`:

| Step | Values |
|---|---|
| Database | PostgreSQL, `localhost`, port `5433`, name, user and password `persuader`. With another name, such as `persuader_2`, it creates that database |
| Server | as suggested; the test realm knows the ports 8420 and 8421 |
| Sign-in | Keycloak, `http://localhost:8081/realms/persuader`, client ID `persuader-server`, client secret `persuader-dev-secret` |
| Administrator | "exists": later sign in as `admin`/`admin`. Or create one; the administrator of Keycloak is `admin`/`admin`, too |

For a second server, leave the first one running and start `cargo run -- setup` again in another terminal. It notices the
`.env` file and suggests the folder `instance-2` and the port 8421. With the same database it asks whether to install a
further server of the same installation or a separate one.

### Reset everything

This deletes the installation with **all data**: users, projects, knowledge, and the users created in Keycloak. First end
all servers with Ctrl+C. Then, in the folder of the repository:

```sh
# Linux, macOS, WSL
docker compose down -v
rm -rf .env .env.*.old data data2 backups instance-*
```

```powershell
# Windows (PowerShell)
docker compose down -v
Remove-Item .env, .env.*.old, data, data2, backups, instance-* -Recurse -Force -ErrorAction SilentlyContinue
```

Now `docker compose up -d --wait` and `cargo run -- setup` begin from nothing.

- **Values in the terminal**: variables `PERSUADER_SERVER_...` that are set there win over the installer. `env | grep
  PERSUADER_SERVER` (PowerShell: `Get-ChildItem Env:PERSUADER_SERVER*`) must show nothing.
- **Other databases**: `docker compose -f compose.databases.yaml down -v`, too. A database outside of Docker you delete
  yourself, for example `DROP DATABASE persuader;`.
- **Keycloak keeps you signed in** in the browser. To sign in as somebody else, use a private window.
- **persuader tools**: remove the server there, or sign in again. The desktop app has "Forget" for it.
- `cargo test` needs `DATABASE_URL`, which only `.env.example` has: `cp .env.example .env`, or set it in the terminal.

While working on the interface, `pnpm --dir web dev` serves it at http://localhost:5180 and passes requests on to the
server. Set `PERSUADER_SERVER_PUBLIC_URL=http://localhost:5180` for that.

## Test from the internet

`compose.public.yaml` adds Caddy, which brings HTTPS for a domain that leads to this computer (ports 80 and 443
forwarded by the router, no other program on them). It passes on persuader-server and, below `/keycloak`, the
sign-in pages of the test realm. PostgreSQL, Mailpit and the admin console of Keycloak stay local.

1. In `.env`, set the domain, both addresses and passwords of your own, as the end of the file describes.
2. Start it, with a new Keycloak:

   ```sh
   docker compose -f compose.yaml -f compose.public.yaml down
   docker compose -f compose.yaml -f compose.public.yaml up -d --wait
   cargo run
   ```

The server asks Keycloak at the public address, too, so the domain must also work from this computer. With Docker on
Linux without Docker Desktop, Caddy reaches the server only with `PERSUADER_SERVER_LISTEN=0.0.0.0:8420`. If you
have a Caddy of your own, use the rules in `docker/caddy/Caddyfile` with `localhost:8081` and `localhost:8420`.

## Sign-in with other providers

The [installer](#install) asks for them and saves them for all servers. Without it, set the variables in `.env`. GitHub,
GitLab and Google are turned on then and work as soon as you have entered client id and secret; until then the
sign-in page shows them as not set up. Keycloak and Entra ID are turned on with `PERSUADER_SERVER_KEYCLOAK=true` and
`PERSUADER_SERVER_ENTRA=true`.

| Provider | Register at | Callback address | Variables |
|---|---|---|---|
| GitHub | [Settings → Developer settings → OAuth Apps](https://github.com/settings/developers) | `<public URL>/auth/callback/github` | `PERSUADER_SERVER_GITHUB_CLIENT_ID`, `..._CLIENT_SECRET` |
| GitLab | [Preferences → Applications](https://gitlab.com/-/user_settings/applications), scopes `openid`, `email`, `profile`, "Confidential" | `<public URL>/auth/callback/gitlab` | `PERSUADER_SERVER_GITLAB_CLIENT_ID`, `..._CLIENT_SECRET` |
| Google | [Google Cloud → Credentials](https://console.cloud.google.com/apis/credentials), OAuth client of type "Web application" | `<public URL>/auth/callback/google` | `PERSUADER_SERVER_GOOGLE_CLIENT_ID`, `..._CLIENT_SECRET` |
| Microsoft Entra ID | [App registrations](https://entra.microsoft.com/#view/Microsoft_AAD_RegisteredApps/ApplicationsListBlade), "Accounts in this organizational directory only", platform "Web" | `<public URL>/auth/callback/entra` | `PERSUADER_SERVER_ENTRA_CLIENT_ID`, `..._CLIENT_SECRET` (the value of the secret), `..._URL` |

For testing, `http://localhost:8420` works as public URL with all of them.

**Entra ID** serves one tenant: `PERSUADER_SERVER_ENTRA_URL=https://login.microsoftonline.com/<tenant id>/v2.0`, with the
id, not the domain. The installer accepts the domain, too, and looks the id up. The addresses `common` and
`organizations` are refused, because everybody with a Microsoft account of any company could sign in there. The email
address of an account appears when the user has one in Entra ID.

Whoever signs in for the first time waits for an administrator. Administrators from the start are the email addresses
in `PERSUADER_SERVER_ADMINS`, if the provider has confirmed them. Entra ID does not say whether it has, so there the
link of the installer makes the first administrator. GitLab passes on an address only when it is public
in the GitLab profile. One user can connect several providers on the page "Account".

## Extensions

On the page "Extensions" administrators upload the folder of an [extension](https://github.com/UXMichael/persuader#extensions)
of persuader, with its `extension.json`, up to 20 MB. At first only administrators see it; they then choose who gets it,
all users or the members of chosen teams. "New version" replaces the files, older ones are not kept. `.git` is left out.

The server reads the files to show what an extension contains and never runs any of them. A tool asks its user before
anything in an extension works, also after an update. persuader 0.16.0 (`/extensions offered`) and the workbench 0.14.0
(page "Extensions") install from a server that the user is signed in to. For other tools in Rust,
`persuader_client::extensions` lists what is offered and loads the files:

| Request | Answer |
|---|---|
| `GET /api/v1/extensions` | what the user may get, with contents and fingerprint |
| `GET /api/v1/extensions/<name>/files` | the files in Base64 |

## Plugins

A plugin adds a rule of your own to the server: it checks what users save and can refuse it with a reason. It is one file,
a [WebAssembly component](https://component-model.bytecodealliance.org), which administrators upload on the page
"Plugins", up to 20 MB. A new plugin does nothing until an administrator turns it on. All changes on the page count at
once on every server, without a restart. Extensions, in contrast, are for the tools, and the server never runs them.

| Event | When | What the plugin gets, besides `settings` and `user` |
|---|---|---|
| `save-item` | a work item is created or edited, or comes from another board, where it has no number yet | `project`, `board`, `lanes`, `item`, and `before` when it is edited |
| `move-item` | a work item goes to another lane | `project`, `board`, `lanes`, `item`, and the lane `to` |
| `save-profile` | a profile is created or edited | `profile` with `name`, `description` and `config` |

`settings` is the JSON object from the page, `user` has `name` and `admin`, and `lanes` counts the work items in each
lane before the change. An `item` has `number` (`null` for a new one), `kind`, `title`, `description`, `lane`,
`assignee_id`, `agent` and `priority`.

- A plugin has **no access to files, the network, programs, environment variables or the database**. It sees what it is
  asked about and can do nothing but refuse.
- **When a plugin fails, the change is refused:** if it crashes, reports an error or needs more than 2 seconds or 128 MB.
  The log of the server has the details. Administrators turn the plugin off to go on.
- The rules also count for administrators. They are not asked for other changes, such as deleting, and not about what is
  already saved. Two changes at the same moment do not see each other, so a limit can be exceeded by one.
- While servers are being updated, those before version 0.13.0 do not ask plugins.

The interface is [`plugin.wit`](wit/plugin.wit), which many languages can implement.
[`examples/wip-limit`](examples/wip-limit) is a complete plugin in Rust that limits the work items in a lane.

## Knowledge

On the page "Knowledge" administrators create topics and decide who may read each one: all users or selected ones, who
may also get the right to change its documents. A document is a PDF or a text file in UTF-8 of up to 20 MB. The tab
"Try the search" shows what a client would get.

Clients address a topic by its key, which is made from the first name: "Tax rules in Europe" becomes
`tax-rules-in-europe`. A search looks only into the topics it names. On the page of a project administrators choose its
topics, so that project A uses `tax-rules-in-europe` and project B `spend-categories`: whoever sees the project, through
a team or a role of PM², may then read them, and `GET /api/v1/projects` lists their keys. Such a search:

```sh
curl -H "Authorization: Bearer $TOKEN" -H "Content-Type: application/json" \
  -d '{"topics": ["tax-rules-in-europe"], "query": "reduced VAT rate", "limit": 5}' \
  http://localhost:8420/api/v1/knowledge/search
```

`GET /api/v1/knowledge` lists the topics of the user. In Rust, `persuader_client::knowledge` has both.

`persuader_client::sync` keeps a folder of documents of a persuader tool equal to a topic. New documents of the server
come by themselves; what a user changes goes up only when they choose it. An upload names the document it replaces
(`POST /api/v1/knowledge/topics/<key>/documents?replaces=<id>`, or `none` for a new one) and is refused with `outdated`
when somebody else was faster. Whoever loses the right to read a topic gets nothing new, but keeps the copies.

The search ranks by keywords. With an embedding model behind an OpenAI-compatible interface it also ranks by meaning:

```
PERSUADER_SERVER_EMBEDDING_URL=http://localhost:1234/v1
PERSUADER_SERVER_EMBEDDING_MODEL=text-embedding-nomic-embed-text-v1.5
```

The texts of the documents and the queries go to that model. All servers must name the same one; after a change, the
documents are prepared again. Documents, texts and vectors are in the database. Each server copies the vectors into a
LanceDB database in its data directory, needs no backup of it and builds it again when it is missing. Servers with
different databases need different data directories.

## Options

As environment variable, in `.env` or on the command line (`--listen`, ...); `cargo run -- --help` lists all. The
public URL and the providers can also be in the database, where the installer saves them; the others win over it.

| Variable | Default | |
|---|---|---|
| `PERSUADER_SERVER_DATABASE_URL` | | database, see "Databases" |
| `PERSUADER_SERVER_AUTO_MIGRATE` | `true` | update the tables at the start; otherwise with `persuader-server migrate` |
| `PERSUADER_SERVER_LISTEN` | `127.0.0.1:8420` | address and port |
| `PERSUADER_SERVER_PUBLIC_URL` | `http://localhost:8420` | address in the browser, without a path |
| `PERSUADER_SERVER_ADMINS` | | email addresses of administrators, separated by commas |
| `PERSUADER_SERVER_DEVICE_KEYS` | `false` | bind the tokens of tools to their device, see "Security of the connection" |
| `PERSUADER_SERVER_WEB_DIR` | | the built web interface; a release has it in the program, otherwise `web/dist` |
| `PERSUADER_SERVER_DATA_DIR` | `data` | the vector database of this server |
| `PERSUADER_SERVER_EMBEDDING_URL`, `_MODEL` | | embedding model for the search by meaning |
| `PERSUADER_SERVER_EMBEDDING_API_KEY` | | its key, if it needs one; only as a variable |
| `PERSUADER_SERVER_NAME` | name of the computer | name of this server on the page "System" |
| `PERSUADER_SERVER_BACKUP_DIR` | `backups` | where an update saves the database |
| `PERSUADER_SERVER_RESTART` | | command that restarts the server after an update |
| `PERSUADER_SERVER_UPDATE_URL` | releases on GitHub | list of the releases, for a copy in your own network |
| `PERSUADER_SERVER_GITHUB`, `_GITLAB`, `_GOOGLE` | `true` | offer this provider |
| `PERSUADER_SERVER_KEYCLOAK`, `_ENTRA` | `false` | offer Keycloak or Microsoft Entra ID |
| `PERSUADER_SERVER_SECRET_KEY` | | opens the client secrets that the installer has saved in the database; only as a variable |
| `..._URL` of a provider | public address | your own GitLab, GitHub Enterprise, Keycloak realm or Entra ID tenant |
| `..._CLIENT_ID`, `..._CLIENT_SECRET` of a provider | | what the provider gave you; the secret only as a variable |

## Projects, teams and boards

A project belongs to one or more teams and has any number of Kanban boards, with the lanes and kinds of work items
that boards of persuader have. Everybody can move, change, assign and comment on the work items of their projects.

| | Administrator | Lead of a team | Member of a team |
|---|---|---|---|
| See projects and work on their boards | all | of the own teams | of the own teams |
| Create and change projects and boards, delete boards | all | of the own team | |
| Add and remove members, choose leads | all teams | the own team | |
| Create and delete teams, delete projects | yes | | |

Leads see the names and email addresses of all active users, to find new members. Boards, projects, portfolios,
documents and teams show the changes of others at once: the server tells every open page over a WebSocket
(`/api/v1/live`), also about changes that were made at another server with the same database, after half a second at
most. Without a connection the page asks every ten seconds. Agents work on these boards
as steps of [workflows](#workflows-of-agents); the boards that persuader keeps in files stay separate.

A project also has **milestones**: a name, what is reached with it, and the day by which that is to happen. A work item
of any board can lead to one, and the page of the project shows how much of that work is done. Everybody who works in the
project may change them. A milestone counts as reached when somebody says so, not when its work is done.

Each work item can have a **priority** by MoSCoW (must, should, could, won't) and up to 20 **attachments** of up to
10 MB each. They are in the database, so every server has them and backups contain them. A work item goes either to a
person or to an **agent**, which is a name and no account: "Claude" is always offered. Programs find what they have to do
with `GET /api/v1/work?agent=Claude`, for example Claude Desktop through persuader-workbench. They work with the sign-in
of a user and may do what that user may do.

A work item can wait for others of its project, its **predecessors**, also on other boards; those that wait for it are its
**successors**. It counts as blocked until all its predecessors are done. The boards show that, but nobody is kept from
moving it. Work items cannot wait for each other in a circle.

A work item can move to another board on which the user works. It gets a new number there and keeps its lane, comments and
attachments. In another project it loses its milestone and links, and an assignee who does not work there.

| Request | |
|---|---|
| `GET /api/v1/projects/<id>` | also has its `milestones` with the numbers of `open` and `done` work items |
| `POST /api/v1/projects/<id>/milestones`, `PUT`, `DELETE /api/v1/milestones/<id>` | with `name`, `description`, `due` (a day such as `2027-03-31`), `reached`; `PUT` with the `version` that was changed |
| `POST /api/v1/boards/<id>/items`, `PUT .../items/<number>` | with `milestone_id`; `PUT` without this key changes nothing about it |
| the same | with `priority` (`must`, `should`, `could`, `wont` or `null`) and `agent` (a name or `null`); `PUT` without these keys keeps them, but an item with an `assignee_id` has no `agent` |
| the same | with `predecessors` and `successors`, lists of `{ "board_id", "number" }`; `PUT` without a key keeps these links. The answers also have the name of the board, `title` and `lane` of each, and a board has `candidates`: the work items of the project in Backlog and Ready |
| `POST /api/v1/boards/<id>/items/<number>/transfer` | moves it to the board `board_id`; the answer has its new `number` |
| `GET /api/v1/work?agent=<name>` | the open work items of an agent on all boards that the user sees |
| `GET`, `POST /api/v1/boards/<id>/items/<number>/attachments` | lists files, adds one with `name` and `content` (Base64) |
| `GET`, `DELETE .../attachments/<file>` | the file as JSON with `name` and `content` (Base64) |
| `GET .../attachments/<file>/text` | the text of a text file or PDF in pieces, `from` and `length` in characters, or the places with the words in `find`; for agents, whose context a long file would fill |

## Workflows of agents

A project can have agents (a role, a model, whether they may change files, what they may do with the project, and MCP
servers) and workflows in which they
work. A workflow has steps and lines between them, in any shape:

| Step | |
|---|---|
| Agent | does a task. Texts insert the results of other steps with `{{name}}` and the input of the run with `{{input}}` |
| Decision | goes on along one of its lines, chosen by rules or by an agent |
| Approval | waits until a person approves, or sends it back with a note |
| Other workflow | a whole workflow as one step |

Several lines from one step run at the same time, and a step with several lines to it waits for all that are on their
way. Lines may lead back; each workflow has a highest number of rounds, so that every loop ends.

- **The server runs nothing.** It keeps the drawing with all versions and what each run has done. The
  [workbench](https://github.com/UXMichael/persuader-workbench) runs a workflow on the computer of the user, with their
  models and approval rules. A [runner](#runners) can do it instead, also while that computer is off.
- Whoever works in the project may see, change and start its workflows; those above it only look. Only the user who
  started a run writes to it.
- Every change is a new version, and a run stays with the version it began with.
- An agent can be allowed to read the project or to change it: to create boards, work items and milestones, and to change
  them. The workbench gives it the tools for that and sends the requests with the sign-in of the user who runs the
  workflow, so the agent can do no more than they can. Nothing is changed before they have approved it.
- Agents hold no keys, only the names of environment variables.
- An agent or workflow that is a step somewhere cannot be deleted.

| Request | |
|---|---|
| `GET /api/v1/projects/<id>/workflows` | the workflows and agents of a project |
| `POST /api/v1/projects/<id>/workflows`, `PUT`, `DELETE /api/v1/workflows/<id>` | with `name`, `description`, `definition`; `PUT` with the `version` that was changed |
| `GET /api/v1/workflows/<id>/versions/<number>` | an earlier drawing |
| `POST /api/v1/projects/<id>/agents`, `PUT`, `DELETE .../agents/<id>` | the same for agents |
| `GET /api/v1/workflows/<id>/runs`, `GET /api/v1/runs/<id>` | the runs, and one with the result of each step |
| `PUT /api/v1/runs/<id>` | the whole run as the tool knows it; a lower `revision` than the saved one changes nothing |

The format is in [`crates/persuader-workflows`](crates/persuader-workflows), which the tools use, too. [`crates/persuader-runs`](crates/persuader-runs)
runs workflows on the computer of a tool; the server itself runs nothing.

### Runners

A runner is a program on a computer of its own that asks the server for runs and works them off. Its agents work
with the project on the server and, if the operator names a Git repository for the project, with its files. Then the
result is a branch. Each run has a folder of its own that is deleted afterwards. Administrators manage them on the page "Runners". Everybody starts runs on the page "Workflows" or in the
app, and answers their questions there.

- Only administrators create a runner, and release it for single projects. Its key is shown once. Whoever has it gets the
  runs of these projects, so keep it like a password: it is not bound to a device key, and works also with
  `PERSUADER_SERVER_DEVICE_KEYS=true`.
- Whoever works in a project can start its workflows on a runner. The run works with the workflows and agents as they were
  at that moment.
- For each run the runner gets a token that is valid for a minute and has to be renewed. It has the rights of the user who
  started the run, in this one project, without deleting anything, moving a work item to Done or marking a milestone as
  reached. When the user loses the project, or the runner is blocked, the token ends at once.
- What the agents ask is saved. Only the user who started the run can answer, and nobody answers for them.
- When a runner vanishes, another one goes on with the run after a minute. After three times it has failed, with the
  problem `lost`.
- Whoever started a run can pause, resume and cancel it; who leads the project can pause and cancel it.

**Set one up**

1. Create the runner as an administrator on the page "Runners", choose its projects, and copy the lines with its key.
2. Write the config of the agent with your model to `runner-data/agent/.persuader.conf.json`, as for persuader itself.
   A `models.json` can lie beside it. The model and its costs are yours, not those of the users.
3. Write these lines and the key of your model to `runner.env`, which only you should be able to read:
   ```
   PERSUADER_RUNNER_SERVER=https://persuader.example.com
   PERSUADER_RUNNER_KEY=runner_...
   ANTHROPIC_API_KEY=...
   ```
4. Start it: `docker compose -f compose.runner.yaml up -d --build`. Without Docker, run `persuader-runner` from the
   release in a folder with that file as `.env`.

Built from source: `cargo run -p persuader-runner -- --server https://persuader.example.com`. Its agents are a part of it
([`crates/persuader-adk`](crates/persuader-adk)), so no other program is needed.

| Option | |
|---|---|
| `--server`, `PERSUADER_RUNNER_SERVER` | address of the server, with `https://` unless it is on the same computer |
| `PERSUADER_RUNNER_KEY` | the key; only from the environment or `.env` |
| `--data-dir`, `PERSUADER_RUNNER_DATA_DIR` | folder of the runner, `runner-data` by default |
| `--parallel`, `PERSUADER_RUNNER_PARALLEL` | runs at the same time, 4 by default |
| `--models`, `PERSUADER_RUNNER_MODELS` | models that agents may choose; all others are replaced by that of the config |
| `--max-cost`, `PERSUADER_RUNNER_MAX_COST` | US dollars at which a run stops, counted after each step and only for models with known prices |
| `--fetch`, `PERSUADER_RUNNER_FETCH` | lets agents read web pages after a question; they then reach the network of the runner, too |

**What agents can reach.** Whoever starts a run does not operate the runner, so their yes must not open its computer.
Commands, notes and web pages are therefore missing, whatever the config allows, and so are files without a repository.
Of the MCP servers only those run that `runner-data/agent/mcp-servers.json` lists exactly as the workflow defines them:

```json
[{ "name": "tickets", "url": "https://tickets.example.com/mcp", "token_env": "TICKETS_TOKEN" }]
```

Such a server works with your access for everybody whose project may use the runner. Every call of an MCP tool, also of the
project, asks the user who has started the run. After 24 hours without an answer the run stops.

**Files of a project.** `runner-data/agent/repositories.json` says which repository belongs to which project. The id of a
project is in the address of its page:

```json
{ "0198c0de-...": { "url": "https://github.com/shop/app", "branch": "main", "token": "SHOP_TOKEN" } }
```

| Key | |
|---|---|
| `url` | with `https://`, or for SSH with a key of the runner's account; never with a password |
| `branch` | where runs begin; the default branch of the repository if it is missing |
| `token` | the environment variable with the access token, for example in `runner.env`; it needs to read and write contents |
| `user` | the name that goes with the token, `x-access-token` by default as for GitHub; GitLab takes `oauth2` |
| `name`, `email` | who the commits are from |

- Each run works in a fresh checkout on the branch `persuader/<workflow>-<part of its id>`. After each step the runner
  pushes what has changed, so another runner can go on. The page of the run shows the branch, and you review it like any
  other. The runner never merges and never pushes with force. Protect your main branch all the same: the token could do
  both.
- Agents read and edit files only inside the checkout, without a question for each. Whoever may start workflows of the
  project can therefore read its whole repository. Edits of files that steer an agent, such as `AGENTS.md`, still ask.
- Agents run no commands there, so no tests and no builds. Let the CI of the repository check the branch.
- Links in the repository are plain files for the agents, submodules and Git LFS are not loaded, and the settings, MCP
  servers and skills of persuader or Claude in it do not count. Instructions in `AGENTS.md`, `CLAUDE.md` and
  `CONVENTIONS.md` do.
- Every runner of the project may take a run, so give the repository to all of them. A run that has a branch only goes to
  one that has a repository.
- The file is read when the runner starts, which needs `git` on its computer.

A run that cannot go on has a `problem`: `lost` (three runners vanished with it), `rights` (the user may not work in the
project any more), `cost`, `unanswered`, or a text.

| Request of a user | |
|---|---|
| `GET`, `POST /api/v1/runners`, `PUT`, `DELETE .../<id>` | administrators only; `name`, `blocked` and `projects` (ids). The answer to `POST` has the `key` |
| `POST /api/v1/runners/<id>/key` | a new `key`; the old one ends |
| `GET /api/v1/projects/<id>/workflows` | also has the `runners` of the project, whether they are `online`, and their `repository` |
| `POST /api/v1/workflows/<id>/runs` | starts a run on a runner, with the `version` the user has seen and the `task` |
| `POST /api/v1/runs/<id>/pause`, `/resume`, `/cancel` | |
| `GET /api/v1/questions`, `POST .../<id>/answer` | open questions to the user; an answer has the `option` of a permission, `approved` and `note`, or the `values` of a form by the ids of its parts (null: not filled in) |

| `POST /api/v1/workflows/<id>/schedules` | starts the workflow at set times, see below: `version`, `task`, `days` (1 is Monday, 7 Sunday), `time` (`07:30`) and `time_zone` (`Europe/Berlin`) |
| `PUT`, `DELETE /api/v1/schedules/<id>` | the same fields; only with a `version` it takes over the workflow as it is now |
| `POST /api/v1/schedules/<id>/pause`, `/resume` | |

| Request of a runner | |
|---|---|
| `POST /api/v1/runner/claim` | with its key as `Authorization: Bearer` its `version` and its `repositories` (names by project): the next run with its token, or `null` |
| `PUT /api/v1/runner/run` | with the token of the run, as all below: the whole run as the runner knows it |
| `PUT /api/v1/runner/run/branch` | the `repository` and `branch` with what the agents have changed |
| `POST /api/v1/runner/run/renew` | extends the token; the answer has what the user wants (`run`, `pause`, `cancel`) and new `answers` |
| `POST /api/v1/runner/run/release` | gives the run back, with a `problem` if it cannot go on |
| `POST /api/v1/runner/run/questions`, `DELETE .../<id>` | asks the user, and removes a question once its answer has arrived |

### Schedules

A workflow can start by itself on days of the week, at a time on the clock of a time zone. The server puts the run into the
queue, and a runner of the project takes it like any other. Computers of users are not meant for it, because they may be off.

- The run has the rights of whoever has made the schedule, and its questions wait for them.
- The schedule keeps the workflow and its agents as this user has seen them. When somebody changes them, the list says
  `outdated`, and the schedule runs the old ones until its user takes over the new ones.
- Only this user changes or resumes it. Who leads the project can pause and delete it.
- There is one run at a time: while the last one is not over, also because of an open question, the next time is left out.
- After a downtime of all servers a missed run is made up once, however many times have passed.
- `GET /api/v1/projects/<id>/workflows` has the `schedules` with `next_at` (null: paused), `last_at` and the `problem` of the
  last time: `busy`, `no_runner`, or `rights`. With `rights` the user may not work in the project any more, and the schedule
  is paused.

### Runs on your own computer

The workbench is a runner for its user alone, as long as it is open, also in the background. So you can start a workflow
in the browser for one of your computers ("On my computer"), and answer its questions wherever you are.

- The workbench asks for work with your sign-in. It gets only the runs that you have started for just this computer, and
  the token of a run has the same limits as on a runner. No administrator has to release anything.
- The agents work with your config, models and rules, in the workspace that belongs to the project there. In a Git repository
  each run has a worktree and a branch of its own, which stays on your computer: nothing is merged or pushed. Without a
  workspace they have no files and run no commands.
- MCP servers only start if you have allowed exactly their definition on that computer before.
- If the computer is off, the run waits. One that has not asked for work for 30 days is not offered any more.

| Request | |
|---|---|
| `POST /api/v1/computers/<id>/claim` | with the sign-in of the user, the `name` and `version`; the computer has chosen its id itself. The next run, or `null`, as for a runner |
| `GET /api/v1/projects/<id>/workflows` | also has your `computers` |
| `POST /api/v1/workflows/<id>/runs` | with `computer`, the id of one of them |

## Portfolios, programmes and projects after PM²

[PM²](https://pm2.europa.eu) is the project management method of the European Commission. A portfolio holds programmes
and projects, a programme holds projects. A project outside of a portfolio works as before and runs at once.

**Way of a project.** In a portfolio a programme or project starts as a candidate: identified, evaluated, prioritised,
approved. Once started it goes through the phases Initiating, Planning, Executing and Closing. Before a phase gate
opens, these documents have to be approved, or waived with a reason:

| Step | Project | Programme |
|---|---|---|
| Approve | Project Initiation Request | Programme Initiation Request |
| Initiating to Planning | Business Case, Project Charter | Business Case, Programme Charter |
| Planning to Executing | Project Handbook, Project Work Plan | Programme Handbook, Programme Work Plan |
| End | Project-End Report | Programme-End Report |

All other documents of PM² are there as templates, too. Texts are Markdown, each with its current and its approved
version. Every decision is kept in the history with its author, time and note.

**Roles give rights**, in the unit where somebody has them and in everything below. They come on top of the rights of
teams, and administrators may do everything.

| Role | May above all |
|---|---|
| Portfolio Directing Group (all portfolios) | create portfolios; approve, reject, suspend and terminate |
| Portfolio Support Office (all portfolios) | evaluate, prioritise |
| Portfolio Manager | create programmes and projects in the portfolio, evaluate, prioritise |
| Programme Owner, Project Owner | open phase gates, approve documents; the Programme Owner also approves its projects |
| Programme Manager, Project Manager | write most documents, give roles; the Project Manager also manages the boards |
| Business Manager and the other roles | write the documents that PM² gives them; roles of a project work on its boards |

`src/pm2.rs` has the complete rules with their sources in the guides. Roles above a project let somebody look at its
boards, not change them. Where PM² names a committee as approver, its chair approves here.

The pages come from the package `@uxmichael/persuader-projects` of persuader-workbench, which shows the same ones.

## Security of the connection

- **Encryption**: the persuader tools connect with HTTPS and TLS 1.3 only. Without HTTPS they reach a server on their
  own computer (`localhost`) and no other, also not in the own network. The certificate must be one that the
  computer trusts; for a certificate authority of your own, install it in the system.
- **Tokens**: a tool keeps its token in the keychain of the system (Windows Credential Manager, macOS Keychain,
  Secret Service on Linux). Where there is none, for example in WSL, it stays in `~/.persuader/servers.json`, which
  only you can read. macOS asks once for every tool whether it may read the entry.
- **Device keys**, off by default: with `PERSUADER_SERVER_DEVICE_KEYS=true`, every tool makes a key of its own when it
  signs in and signs each request with it (DPoP, RFC 9449). A copied token alone is worth nothing then. Programs
  that run with your account on your computer could still use the key.

After turning device keys on, all tools have to sign in again; browsers are not affected. Set the option the same on
all servers. Tokens that are bound to a key need it also after the option was turned off. Tools must reach the server
under its public address, and before version 0.2 of `persuader-client` they cannot use device keys.

## Databases

| Database | Address | Tested with |
|---|---|---|
| PostgreSQL | `postgres://user:password@host:5432/name` | 18 |
| MariaDB | `mariadb://user:password@host:3306/name` | 11.8 |
| SQL Server | `mssql://user:password@host:1433/name` | 2022 |
| Oracle | `oracle://user:password@host:1521/service` | 23 (Free) |

Create an empty database (Oracle: a user with `CREATE SESSION`, `CREATE TABLE` and a quota) with UTF-8 as character
set; the server creates the tables. Special characters in user and password are percent-encoded, for example `%40`
for `@`. No client software of the database is needed.

- **Encryption**: PostgreSQL `?sslmode=verify-full`, MariaDB `?ssl-mode=VERIFY_IDENTITY`. SQL Server is always
  encrypted; for a certificate of its own add `?ca=/path/server.pem`, or for tests `?trust-certificate=true`. Oracle
  `?tls=true`, with a wallet `&wallet=/path`.
- **SQL Server**: sign-in with user and password only. Turn on
  `ALTER DATABASE name SET READ_COMMITTED_SNAPSHOT ON`, so that reading does not wait for writing.
- **Oracle**: Oracle calls its driver for Rust a beta. Test with a copy of your data before you rely on it.

The server updates the tables when it starts. If its user must not change tables, set
`PERSUADER_SERVER_AUTO_MIGRATE=false` and run `persuader-server migrate` as another user; `migrate --check` only
says what there is to do. PostgreSQL and SQL Server take back an update that fails; MariaDB and Oracle cannot, there
the next start goes on where it stopped.

To try the others: `docker compose -f compose.databases.yaml up -d --wait`, addresses are in `.env.example`. The
tests run with every database, for example
`DATABASE_URL=mariadb://root:persuader@localhost:3307/mysql cargo test`; the user must be allowed to create databases.
For SQL Server use `mssql://sa:Persuader-1@localhost:1434/master?trust-certificate=true`, for Oracle
`oracle://system:persuader@localhost:1522/FREEPDB1`.

## Install

Unpack a [release](https://github.com/UXMichael/persuader-server/releases) into a folder of its own and run there:

```sh
persuader-server setup
```

A page opens in the browser. Only this computer can reach it, and only with the key in its address. For a server without
a browser the terminal shows how to open the page through SSH. The page leads through these steps and saves nothing before
the last one:

1. **Database**: which one, and a check of the connection. If the database does not exist, it is created (not with
   Oracle). If it has an installation already, the page asks whether this is to be a **separate instance**, which needs a
   database of its own, or a **further server** of the same installation. A further server takes over sign-in and
   address and only asks for the key of the installation.
2. **Server**: public address, port, name and folder.
3. **Sign-in**: Keycloak or Microsoft Entra ID. The provider is asked whether address, client ID and secret are right.
4. **More providers**: GitHub, GitLab and Google, if you like.
5. **Administrator**: an account that exists at Keycloak or Entra ID, or a new one. In Keycloak the installer creates it;
   in Entra ID you do that yourself, because the server gets no right to change users there.
6. **Install**: the tables are created, the settings saved, and the server starts. Sign in with the link that appears:
   this account becomes the first administrator. The link is valid once, for one hour.

What is stored where:

| Place | Content |
|---|---|
| Database, for all servers | public address, providers with client ID and secret, the secrets encrypted (AES-256-GCM) |
| `.env` in the folder, for this server | address of the database with its password, `PERSUADER_SERVER_SECRET_KEY`, port, name |

**Keep `PERSUADER_SERVER_SECRET_KEY` safe.** Every server of the installation needs the same one, also after a backup has
been restored. If it is lost, delete the shared settings with `DELETE FROM settings WHERE name = 'server'` and run
`persuader-server setup` again; users and data stay.

To change the sign-in later, stop the server, run `persuader-server setup` in its folder, and choose "Set up the server in
this folder again" and "the same installation, but set up the sign-in again for all servers". The former `.env` file is kept as `.env.<time>.old`.
Restart the other servers afterwards. A server that was set up without the installer goes on working as before.

The installer does not set up a service of the system: for a start with the computer, use for example systemd with
`WorkingDirectory=` set to the folder.

## Update

A [release](https://github.com/UXMichael/persuader-server/releases) has one archive for each platform: Linux on x86-64
and ARM (glibc 2.35 and OpenSSL 3, for example Ubuntu 22.04 or Debian 12), macOS on Apple Silicon and Windows. It
contains the program with the web interface.

```sh
persuader-server update --check
persuader-server update --restart "systemctl restart persuader-server"
```

Run it in the folder of the server, as a user who may write there. The update

1. loads the release and compares its checksum with the one that GitHub names,
2. starts the new program to see that it runs here and reaches the database,
3. saves the database to `backups/`, if tables will change,
4. updates the tables,
5. swaps the program and keeps the old one as `persuader-server.old`,
6. restarts the server, if it knows how.

Until then the old version goes on working, also when a step fails. Changes to the tables only add something, so
several servers with one database can be updated **one after another without a break**; the previous version works with
the new tables. The page "System" shows administrators which servers still need the update. It does not start one:
whoever takes over a session must not be able to change the program.

- **A certain version**: `update --version 1.2.3`, also an older one or a beta.
- **Without internet**: load the archive elsewhere and use `update --file persuader-server-....tar.gz`. Check the
  checksum yourself then.
- **Back to the old version**: put `persuader-server.old` back and restart. The tables can stay as they are.
- **Back to the old data**: `persuader-server restore backups/....backup` with the address of an **empty** database.
  Everything after the backup is lost.

`persuader-server backup <file>` saves the database at any time. The file has everything, including email addresses,
so keep it as safe as the database. It can be restored into **another kind of database**, for example to move from
PostgreSQL to Oracle: stop all servers, `backup`, change `PERSUADER_SERVER_DATABASE_URL`, `restore`, start. For large
databases and regular backups use the tools of the database, and `update --no-backup`.

## Behind a proxy and with several servers

The server speaks HTTP; a proxy in front brings HTTPS. With Caddy:

```
persuader.example.com {
    tls {
        protocols tls1.3
    }
    reverse_proxy localhost:8420 localhost:8421 {
        health_uri /health
    }
}
```

Caddy passes on WebSockets by itself. Other proxies need a setting for `/api/v1/live`, for nginx `proxy_http_version
1.1` and the headers `Upgrade` and `Connection`; the server says something there every 25 seconds, so a time limit has
to be longer than that. Connections start only from pages at the public URL.

Set `PERSUADER_SERVER_PUBLIC_URL=https://persuader.example.com` for every server and register the callback addresses
with it. All servers use the same database, which also holds the sessions, so every server can answer every request
and a user stays signed in when one fails. For protection against a failure of the database, run it
with replication. To try two servers on one computer:

```sh
cargo run -- --listen 127.0.0.1:8421 --public-url http://localhost:8421 --data-dir data2
```

## License

Copyright 2026 UXMichael. Licensed under the [Apache License, Version 2.0](LICENSE).
