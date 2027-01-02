# How the server works

For agents and people who change this repository. [architecture.md](architecture.md) says which program has which
task, [AGENTS.md](../AGENTS.md) has the folders and the rules. This page shows how the parts work together: read the
part you change, then the `//!` comment at the top of its files. The client is described in
[docs/architecture.md](https://github.com/UXMichael/persuader-workbench/blob/main/docs/architecture.md) of
persuader-workbench.

## In short

- One program (axum), one shared database, any number of servers side by side. What a server holds in memory is only a
  copy or belongs to one connection.
- The server keeps, decides and tells. It never runs an agent, a workflow or a file of an extension. Only plugins run
  in it, as WebAssembly without access to anything.
- Every client is equal: browser, desktop app, workbench, runner and command line tool use the same `/api/v1`. The
  rights are checked here, never only in an interface.

## The way of a request

```
request -> router (main.rs) -> who is it? (auth/session.rs) -> handler (projects.rs, units.rs, ...)
                                                                 |  may they? Rights, pm2.rs
                                                                 |  is it valid? Issue, plugins
                                                                 v
                                             Store (store/*.rs: all SQL) -> Db (db/: four databases)
                                                                 |
                                                                 +-> commit tells the clients (live.rs)
```

1. **Router.** `router` in `src/main.rs` joins the `router()` of each module. Headers such as the CSP are added there.
2. **Who.** A handler says with the type of its argument whom it lets in: `Caller` (signed in), `Active` (and active),
   `Admin`. They accept the cookie of a browser, the token of a tool (`Bearer`, or `DPoP` with a device key) and the
   token of a run. That of a run has a `scope`: one project, and only the requests in `RUN_REQUESTS`.
3. **May they.** Everything about projects, boards and work items begins with `open_project` or `open_board`, or
   `work_board` to change items. Who may not see something gets `NotFound`, so they do not learn that it exists. Roles
   of PM² are in `pm2.rs`.
4. **Valid.** Mistakes are collected as `Issue`s with the path of the field, so that forms show them at the right
   place. Then `Plugins::check` asks the plugins of the event.
5. **Change.** `Store` has one method per change, in a transaction. Entries have a `version`: who saves an older one
   gets `Outdated` instead of overwriting the work of somebody else.
6. **Answer.** `ApiError` in `src/error.rs` becomes `{"error": code, "message": text}`. The interfaces translate the
   code.

## Data

| Area | Tables | Code |
|---|---|---|
| Accounts, sign-in | `users`, `identities`, `sessions`, `login_attempts`, `device_grants` | `auth/`, `api.rs`, `store.rs` |
| Environment profiles | `profiles` | `profiles.rs` |
| Teams and projects | `teams`, `team_members`, `projects`, `project_teams` | `projects.rs`, `store/projects.rs` |
| Boards | `boards`, `work_items`, `work_item_comments`, `work_item_attachments`, `work_item_links`, `milestones` | `projects.rs`, `attachments.rs`, `milestones.rs` |
| PM² | `portfolios`, `programmes`, `units`, `unit_roles`, `unit_documents`, `unit_decisions` | `units.rs`, `pm2.rs` |
| Knowledge | `topics`, `topic_members`, `project_topics`, `documents`, `passages`, `document_words`, `embeddings` | `knowledge/` |
| Workflows | `workflow_agents`, `workflows`, `workflow_versions`, `workflow_runs` | `workflows.rs`, format in `crates/persuader-workflows` |
| Runners | `runners`, `runner_projects`, `workflow_jobs`, `workflow_questions` | `runners.rs`, `store/runners.rs` |
| Schedules | `workflow_schedules` | `schedules.rs`, `store/schedules.rs`; every server looks for those that are due, and whoever moves the next time first queues the run |
| Extensions, plugins | `extensions`, `extension_teams`, `plugins` | `extensions.rs`, `plugins/` |
| The servers themselves | `servers`, `settings` | `system.rs`, `settings.rs` |

SQL is written once for PostgreSQL, MariaDB, SQL Server and Oracle; the top of `src/db/mod.rs` says what that rules
out. Tables change only through new files in `migrations/`.

## How clients hear of changes

Each client keeps one WebSocket to `/api/v1/live` and says which boards it shows. A change counts up
`boards.revision`, or replaces the stamp of the overview, in the database. Each server looks there twice a second, and
at once after a change of its own, so clients of other servers hear of it, too. The message only says **that**
something has changed. The client loads it again, which checks the rights. A lost message does no harm.

## Signing in

- **Browser:** to the provider and back (`auth/mod.rs`, `oidc.rs`, `github.rs`), then a session in a cookie. Requests
  that change something need the header `x-persuader-request`.
- **Tools:** the tool opens the browser, the user confirms, and the tool exchanges a code for a token
  (`auth/device.rs`). The other side is `crates/persuader-client`, which keeps the token in the keychain.
- New accounts wait until an administrator activates them.

## Workflows and runs

The server keeps the drawing of a workflow and the records of its runs. Who runs it:

| Place | How it gets the run | Code |
|---|---|---|
| The workbench in front of the user | the user starts it there; the records are sent to the server | `persuader-runs` |
| A computer of the user in the background | claims runs that this user has started for it, with their sign-in | `persuader-runs/src/claims/computer.rs` |
| A runner of an administrator | claims runs of the projects it is released for, with its key | `persuader-runner` |

A claimed run is leased for 60 seconds and renewed all the time. When the program vanishes, the run becomes free, and
each claim has a new token, so the one before cannot write any more. Questions of an agent go to the user who started
the run (`workflow_questions`); nobody else answers them. There are three
kinds: an approval is a step of the workflow and waits for days, a permission is a tool call, and a form
(`ask_user` of `persuader-adk`) has fields and choices. Permissions and forms end with the process of the agent. The
server checks a form and each answer with `Form` of `persuader-workflows`.

```
persuader-runs: engine.rs follows the lines -> steps.rs, one agent per step -> persuader-agent (ACP in memory) -> persuader-adk
                                                   +-- tools.rs: boards of the project, as an MCP server for this step
```

`trial.rs` goes through a workflow without any agent: the user gives the answers in their place and sees the way it takes
and what each agent would be told. It uses the same `engine.rs`, asks no model and keeps nothing.

`draft.rs` lets a model propose a workflow, or a change of one, from what the user wishes in words. The workflows and agents
it reads come from others, so it asks the model directly (`Chat` of `persuader-adk`): without an agent, tools, files or MCP
servers, the model can only answer. The answer is a simple JSON, which becomes a workflow here, with the same checks as
everywhere; the model hears what is wrong and may correct it twice. Nothing is saved: the program shows the proposal with
the new agents and what they may do, and the user takes it over or not. A proposal never names an MCP server.

`persuader-adk` is the agent itself. Each of its tool calls goes through `gate.rs`, which applies the rules of the
user or asks. The workbench uses the same crate for its chats.

## Knowledge

An uploaded document is stored, split into passages (`text.rs`) and found by its words at once (`words.rs`). One of
the servers computes the vectors with the embedding model. Each server copies them into its own LanceDB files, which
can be deleted and come back. Search by meaning is off without an embedding model. What a search may find is always
read from the database (`Store::topics`).

## The web interface

`web/` is React. `web/src/api.ts` has all calls, `App.tsx` the pages. Those for portfolios, projects, teams, boards
and runs are not here but in `workbench/packages/projects`, the components in `workbench/packages/glut`; both are
shared with the workbench. `desktop/` shows the same interface in a window and sends the requests from its Rust side,
which holds the token.

## Where to change what

| You want to | Begin at | Do not forget |
|---|---|---|
| add a request | the module of the area, `router()` | the right type (`Active`, `Admin`), `open_project`, a test in `src/tests.rs` |
| add a column or table | a new file in `migrations/`, `MIGRATIONS` in `db/migrate.rs` | all four databases, and that the version before still works |
| add a field to a work item | `ItemDraft` in `store/projects.rs`, `projects.rs` | `packages/projects/src/api.ts` in persuader-workbench; older clients do not send it |
| change a page of projects or boards | persuader-workbench, `packages/projects` | move the submodule `workbench` afterwards |
| change what a role may do | `pm2.rs` only | the interface shows what the answers allow |
| change what an agent can do | `crates/persuader-adk` | new options are off by default; the workbench pins the commit |
| give agents of workflows a tool for the project | `crates/persuader-runs/src/tools.rs` | `RUN_REQUESTS`; nothing that deletes or moves to Done |
| let plugins check something new | `plugins/mod.rs` | a released `wit/plugin.wit` never changes |
