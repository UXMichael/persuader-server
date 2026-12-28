//! Runs plugins, which are WebAssembly components, with Wasmtime. Their interface is `wit/plugin.wit`.
//!
//! A plugin gets the WASI that the standard libraries of its language need, but nothing behind it. Each call has a
//! new instance with its own memory, so no call can leave anything behind for the next one.
//!
//! The long-term support line 48 of Wasmtime gets security fixes until August 2028: take each `48.0.x`, here and in
//! persuader, whose hooks run in the same way (`src/tools/wasm.rs` there).

use super::About;
use anyhow::{Context, Result, anyhow};
use std::{sync::LazyLock, time::Duration};
use tokio::sync::Semaphore;
use wasmtime::{
    Config, Engine, Store, StoreLimits, StoreLimitsBuilder,
    component::{Component, Linker, ResourceTable},
};
use wasmtime_wasi::{WasiCtx, WasiCtxView, WasiView, p2::pipe::MemoryOutputPipe};

wasmtime::component::bindgen!({
    path: "wit",
    world: "server-plugin",
    exports: { default: async },
});

/// Of one memory; a component can have several.
const MAX_MEMORY: usize = 128 << 20;
const MAX_MEMORIES: usize = 4;
/// Entries of all kinds of tables, which are pointers.
const MAX_TABLE: usize = 1 << 20;
/// How much of what it writes to its error output is kept, for example why it panicked.
const MAX_ERRORS: usize = 4 << 10;
/// Instructions after which other requests get their turn, and a call that takes too long ends.
const YIELD_INTERVAL: u64 = 1_000_000;
/// Somebody waits for the answer.
const TIME_LIMIT: Duration = Duration::from_secs(2);
/// Calls at the same time, so that plugins cannot take all of the memory.
static CALLS: Semaphore = Semaphore::const_new(8);

struct State {
    wasi: WasiCtx,
    table: ResourceTable,
    limits: StoreLimits,
}

impl WasiView for State {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView { ctx: &mut self.wasi, table: &mut self.table }
    }
}

/// Wasmtime has its own error type.
fn plain(error: wasmtime::Error) -> anyhow::Error {
    anyhow!("{error:#}")
}

fn runtime() -> Result<&'static (Engine, Linker<State>)> {
    static RUNTIME: LazyLock<Result<(Engine, Linker<State>)>> = LazyLock::new(|| {
        let mut config = Config::new();
        config.consume_fuel(true);
        let engine = Engine::new(&config).map_err(plain)?;
        let mut linker = Linker::new(&engine);
        wasmtime_wasi::p2::add_to_linker_async(&mut linker).map_err(plain)?;
        Ok((engine, linker))
    });
    RUNTIME.as_ref().map_err(|error| anyhow!("{error:#}"))
}

/// A plugin that is ready to run.
pub struct Module(ServerPluginPre<State>);

impl Module {
    /// Translates the component, which takes milliseconds, with a JavaScript engine in it seconds.
    pub fn new(component: &[u8]) -> Result<Self> {
        let (engine, linker) = runtime()?;
        let component = Component::from_binary(engine, component)
            .map_err(plain)
            .context("this is no WebAssembly component")?;
        let prepared = linker
            .instantiate_pre(&component)
            .map_err(plain)
            .context("the plugin needs something that the server does not offer")?;
        let prepared = ServerPluginPre::new(prepared)
            .map_err(plain)
            .context("the plugin does not have the interface persuader:server-plugin@1.0.0")?;
        Ok(Self(prepared))
    }

    pub async fn describe(&self) -> Result<(String, About)> {
        let about = self
            .call(async |plugin, store| plugin.persuader_server_plugin_plugin().call_describe(store).await)
            .await?;
        Ok((about.name, About { version: about.version, summary: about.summary, events: about.events }))
    }

    /// The reason if the plugin refuses.
    pub async fn check(&self, event: &str, input: &str) -> Result<Option<String>> {
        let answer = self
            .call(async |plugin, store| {
                plugin.persuader_server_plugin_plugin().call_check(store, event, input).await
            })
            .await?;
        answer.map_err(|error| anyhow!("{error}"))
    }

    async fn call<T>(
        &self,
        work: impl AsyncFnOnce(&ServerPlugin, &mut Store<State>) -> wasmtime::Result<T>,
    ) -> Result<T> {
        let _turn = CALLS.acquire().await?;
        let errors = MemoryOutputPipe::new(MAX_ERRORS);
        let state = State {
            // Everything else is off unless it is switched on here.
            wasi: WasiCtx::builder().stderr(errors.clone()).build(),
            table: ResourceTable::new(),
            limits: StoreLimitsBuilder::new()
                .memory_size(MAX_MEMORY)
                .memories(MAX_MEMORIES)
                .table_elements(MAX_TABLE)
                .build(),
        };
        let run = async {
            let mut store = Store::new(self.0.engine(), state);
            store.limiter(|state| &mut state.limits);
            // Time is what limits a call.
            store.set_fuel(u64::MAX)?;
            store.fuel_async_yield_interval(Some(YIELD_INTERVAL))?;
            let plugin = self.0.instantiate_async(&mut store).await?;
            work(&plugin, &mut store).await
        };
        let answer = tokio::time::timeout(TIME_LIMIT, run)
            .await
            .with_context(|| format!("no answer within {} seconds", TIME_LIMIT.as_secs()))?;
        answer.map_err(|error| {
            let written = errors.contents();
            match String::from_utf8_lossy(&written).trim() {
                "" => plain(error),
                written => plain(error).context(written.to_owned()),
            }
        })
    }
}
