# Architecture: who does what

How each program works inside: [server.md](server.md) for the server, and
[docs/architecture.md](https://github.com/UXMichael/persuader-workbench/blob/main/docs/architecture.md) of persuader-workbench for the client.

Three programs, each of which works without the others:

| Program | Repository | What it is |
|---|---|---|
| **Server** | persuader-server | keeps and decides what several people share; runs no agents |
| **Client** (workbench) | persuader-workbench | the app on the computer of a user; its agents work inside of it |
| **Command line tool** | persuader | a program of its own for the terminal |

Neither the server, its runner nor the client builds, packs or starts the command line tool. They share crates with it
(config, models, boards, extensions), and the client reads the same files of the user, so that both can be used side by side.

```
 browser ------ web/ ---------+
                              |  HTTPS, /api/v1        +-- persuader-runner (computer of an operator)
 client --- persuader-client -+--- server -------------+
   |                          |      |                 +-- client in the background (computer of a user)
   |                          |      +-- database (shared by all servers), LanceDB as a local copy
   +-- persuader-runs: workflows, and runs that wait on a server (claims/)
   +-- persuader-agent: starts an agent, ACP in memory
         +-- persuader-adk: the agent (ADK-Rust), its tools, rules, notes, AI Teams
```

`persuader-runs`, `persuader-agent` and `persuader-adk` know nothing of a window, and the runner and the client use the same ones.
The logic of an agent belongs there, never into the client. `persuader-library` is the same for the model library.

Two clients use these crates: persuader-workbench, and the native apps of
[persuader-native-client](https://github.com/UXMichael/persuader-native-client) for Android, Windows, Linux and macOS.

## Tasks of the server

| Task | Where | State |
|---|---|---|
| Accounts and sign-in | `auth/`, `api.rs` | there |
| Teams | `projects.rs` | there |
| Roles and who has them | `units.rs`, rights in `pm2.rs` | there |
| Persistence for the clients, with an interface | `store/`, `db/`, `/api/v1`, changes at once over `/api/v1/live` | there |
| Knowledge (RAG): topics, documents, search by meaning | `knowledge/` | there |
| Who may do what | `pm2.rs`, `Store::topics`, `Store::extensions` | there; the client only shows what the answers allow |

## Tasks of the client

"Server" means that the client manages it through the interface of the server, with the role of the user. Everything else is on the computer.

| Task | Kept | State |
|---|---|---|
| Portfolios, programmes, projects | server | there |
| Boards | server; AI Teams also have local boards | there, twice: see below |
| Workflows of agents | server | there; they run here, in the background, or on a runner |
| AI Teams | config files | there |
| Workspaces | `gui.json` | there |
| Models | `models.json` | there |
| MCP servers | config files | there |
| Plugins (extensions) | folders, `extension-choices.json` | there; the agents use their MCP servers and profiles, not skills, commands, prompts and hooks |
| Memory of the agents | Markdown files | there: see, search, change, delete, empty |
| Documents in the RAG | server | there: upload in a topic, and sync with a folder; the agents search with `search_documents` |

## What has no owner yet

These tasks are in neither list. Each needs a decision before somebody builds it.

1. **Environment profiles of a user.** The server keeps them (`profiles.rs`), which is why it was begun, but the client does not load them
   yet. Until then config files have to be copied by hand.
2. **Two kinds of boards.** AI Teams work on boards in files of the computer, people and workflows on those of the server. One of them
   should go; the server is the one that several people and computers see.
3. **AI Teams of a project.** They are defined in the config of a computer, while the agents of workflows belong to the project on the server.
4. **Costs and usage.** Only each computer knows its own. Nobody sees what a project costs, and there are no budgets but `--max-cost` of a runner.
5. **Keys of the models.** They are environment variables of each computer. That is safe, but nobody can hand them out or withdraw them centrally.
6. **Who has changed what.** There is a history for decisions of PM² and versions of workflows, but none for rights, members and settings.
7. **Notes of several computers.** The memory of the agents does not follow the user to another computer, and a team cannot share it.
8. **Messages.** Questions of agents and assigned work are only seen in the open client or browser; there is no mail or push.
