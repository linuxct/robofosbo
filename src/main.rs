mod bot;
mod bottom;
mod extras;
mod improv;
mod inbox;
mod intelligence;
mod memes;
mod memory;
mod phantoms;
mod profiles;
mod repeat;
mod rules;
mod services;
mod state;
mod telegram;

#[cfg(test)]
mod tests;

use std::{
    collections::{HashMap, VecDeque},
    env,
    fs::{DirBuilder, OpenOptions},
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};

use anyhow::{Context, Result, bail, ensure};
use serde_json::{Value, json};
use tokio::{
    sync::{OwnedSemaphorePermit, Semaphore, mpsc},
    task::JoinSet,
};
use tracing::{info, warn};

use crate::{
    bot::Bot,
    inbox::Inbox,
    intelligence::Conversation,
    phantoms::Phantoms,
    profiles::Profiles,
    rules::Rules,
    services::Services,
    state::State,
    telegram::{BotIdentity, Telegram, Update, WebhookInfo},
};

const CONCURRENT: usize = 16;
const BACKLOG: usize = 128;
const BUILD_REVISION: &str = match option_env!("FOSCBOT_REVISION") {
    Some(revision) => revision,
    None => "local",
};

#[tokio::main]
async fn main() -> Result<()> {
    if env::args_os().nth(1).is_some_and(|arg| arg == "--version") {
        println!(
            "FOSCBot {}\nBuild: {BUILD_REVISION}",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    }

    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| "foscbot=info".into()),
        )
        .init();

    let token = env::var("TELEGRAM_TOKEN").context("set TELEGRAM_TOKEN to the BotFather token")?;
    ensure!(valid_token(&token), "TELEGRAM_TOKEN has an invalid format");
    let http = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(6))
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .context("create HTTP client")?;
    let services = Services::from_env(http.clone())?;
    let rules = Rules::from_env(bot::commands().map(|(name, _)| name))?;
    let data = PathBuf::from(env::var_os("FOSCBOT_DATA").unwrap_or_else(|| "data".into()));
    let assets = PathBuf::from(env::var_os("FOSCBOT_ASSETS").unwrap_or_else(|| "assets".into()));
    ensure!(
        assets.is_dir(),
        "asset directory not found: {}",
        assets.display()
    );
    let mut directory = DirBuilder::new();
    directory.recursive(true);
    #[cfg(unix)]
    std::os::unix::fs::DirBuilderExt::mode(&mut directory, 0o700);
    directory
        .create(&data)
        .context("create bot data directory")?;
    let lock = OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(false)
        .open(data.join("instance.lock"))
        .context("open bot instance lock")?;
    lock.try_lock()
        .context("lock bot data directory; another instance may be using it")?;
    let telegram = Telegram::new(http, &token);
    drop(token);
    let mut shutdown = Shutdown::new()?;
    let startup = async {
        let identity: BotIdentity = telegram
            .call("getMe", &json!({}))
            .await
            .context("get bot identity")?;
        ensure!(
            identity.user.is_bot && identity.user.username.is_some(),
            "Telegram did not return a bot identity"
        );
        if !identity.can_read_all_group_messages {
            warn!(
                "Telegram group privacy is enabled; ordinary group messages require BotFather /setprivacy off and re-adding the bot, or bot admin rights"
            );
        }
        if !identity.supports_inline_queries {
            warn!(
                "Telegram inline mode is disabled; enable it with BotFather /setinline to share FOSC links"
            );
        }
        let me = identity.user;
        let inbox = Arc::new(Inbox::open(&database(&data, "telegram.sqlite3")?, me.id)?);
        let state = State::open(&database(&data, "foscbot.sqlite3")?)?;
        let phantoms = Phantoms::open(database(&data, "phantoms.sqlite3")?)?;
        let profiles = Profiles::open(&database(&data, "profiles.sqlite3")?)?;
        initialize(
            &telegram,
            env::var("FOSCBOT_TAKE_OVER_WEBHOOK").as_deref() == Ok("1"),
        )
        .await?;
        Ok::<_, anyhow::Error>((me, inbox, state, phantoms, profiles))
    };
    let (me, inbox, state, phantoms, profiles) = tokio::select! {
        result = startup => result?,
        signal = shutdown.wait() => return signal,
    };
    info!(username = ?me.username, revision = BUILD_REVISION, "Telegram bot initialized; waiting for updates");
    let bot = Arc::new(Bot {
        telegram: telegram.clone(),
        me,
        assets,
        state,
        services,
        rules,
        conversation: Conversation::default(),
        phantoms,
        profiles,
    });
    let (tx, rx) = mpsc::channel(BACKLOG);
    let mut dispatch = tokio::spawn(dispatch(Arc::clone(&bot), Arc::clone(&inbox), rx));
    let result = tokio::select! {
        result = &mut dispatch => return result?,
        result = poll(&telegram, &inbox, &tx) => result,
        result = bot.profiles.learn(&bot.services) => result,
        result = bot.run_reminders() => result,
        signal = shutdown.wait() => {
            signal?;
            info!("shutting down; draining accepted updates");
            Ok(())
        },
    };
    drop(tx);
    // Bound shutdown latency even when a noisy chat filled the entire queue.
    if let Ok(drained) = tokio::time::timeout(Duration::from_secs(20), &mut dispatch).await {
        drained??;
    } else {
        warn!("shutdown grace period expired; unstarted updates are saved for restart");
        dispatch.abort();
        let _ = dispatch.await;
    }
    result
}

fn database(data: &Path, name: &str) -> Result<PathBuf> {
    let path = data.join(name);
    let mut file = OpenOptions::new();
    file.write(true).create(true).truncate(false);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut file, 0o600);
    file.open(&path)
        .with_context(|| format!("open {name} database file"))?;
    Ok(path)
}

fn valid_token(token: &str) -> bool {
    token.split_once(':').is_some_and(|(id, key)| {
        !id.is_empty()
            && id.bytes().all(|c| c.is_ascii_digit())
            && !key.is_empty()
            && key
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'_' | b'-'))
    })
}

async fn initialize(telegram: &Telegram, take_over_webhook: bool) -> Result<()> {
    let webhook: WebhookInfo = telegram
        .call("getWebhookInfo", &json!({}))
        .await
        .context("inspect existing webhook")?;
    if !webhook.url.is_empty() {
        ensure!(
            take_over_webhook,
            "a webhook is still registered; stop the old bot and set FOSCBOT_TAKE_OVER_WEBHOOK=1 for cutover"
        );
        let deleted: bool = telegram
            .call("deleteWebhook", &json!({"drop_pending_updates": false}))
            .await
            .context("remove existing webhook")?;
        ensure!(deleted, "Telegram did not remove the webhook");
    }
    let commands = bot::commands()
        .map(|(command, description)| json!({"command": command, "description": description}))
        .collect::<Vec<Value>>();
    let registered: bool = telegram
        .call("setMyCommands", &json!({"commands": commands}))
        .await
        .context("register Telegram commands")?;
    ensure!(registered, "Telegram did not register the command menu");
    Ok(())
}

async fn poll(telegram: &Telegram, inbox: &Inbox, tx: &mpsc::Sender<Work>) -> Result<()> {
    let limit = Arc::new(Semaphore::new(BACKLOG));
    enqueue(inbox.pending()?, &limit, tx).await?;
    let mut offset = None;
    let mut backoff = 1;
    let mut ready = false;
    loop {
        match telegram.poll(offset).await {
            Ok(updates) => {
                if !ready {
                    info!("Telegram accepted the first update poll");
                    ready = true;
                }
                backoff = 1;
                if updates.is_empty() {
                    // This request confirmed the previous offset. Drop it so an
                    // idle bot can receive Telegram's randomized next update ID.
                    offset = None;
                } else {
                    let (confirmed, accepted) = inbox.admit(updates)?;
                    offset = confirmed;
                    enqueue(accepted, &limit, tx).await?;
                }
            }
            Err(error) => {
                if matches!(error.code(), Some(400 | 401 | 403 | 404 | 409)) {
                    bail!(
                        "polling stopped: {error}; check credentials, webhook and other running instances"
                    );
                }
                let delay = error.retry_after().unwrap_or(backoff).max(1);
                warn!(%error, retry_in_seconds = delay, "polling failed");
                // Bound bad responses too; Telegram's real retry_after values are short.
                tokio::time::sleep(Duration::from_secs(delay.min(3600))).await;
                backoff = (backoff * 2).min(30);
            }
        }
    }
}

async fn enqueue(
    updates: Vec<Update>,
    limit: &Arc<Semaphore>,
    tx: &mpsc::Sender<Work>,
) -> Result<()> {
    for update in updates {
        let permit = Arc::clone(limit).acquire_owned().await?;
        tx.send(Work {
            update,
            _permit: permit,
        })
        .await
        .map_err(|_| anyhow::anyhow!("update dispatcher stopped"))?;
    }
    Ok(())
}

struct Work {
    update: Update,
    _permit: OwnedSemaphorePermit,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Lane {
    Chat(i64),
    Inline(i64),
}

async fn dispatch(bot: Arc<Bot>, inbox: Arc<Inbox>, mut input: mpsc::Receiver<Work>) -> Result<()> {
    let mut lanes = HashMap::<Lane, VecDeque<Work>>::new();
    let mut upgraded = HashMap::new();
    let mut ready = VecDeque::new();
    let mut running = JoinSet::new();
    let mut closed = false;
    loop {
        while running.len() < CONCURRENT {
            let Some(lane) = ready.pop_front() else {
                break;
            };
            let work = lanes.get_mut(&lane).unwrap().pop_front().unwrap();
            let bot = Arc::clone(&bot);
            let inbox = Arc::clone(&inbox);
            running.spawn(async move {
                let Work { update, _permit } = work;
                let update_id = update.update_id;
                // Claim once before any Telegram send or chat state mutation.
                // If interrupted, a send may already have succeeded. Do not retry.
                if inbox.claim(update_id)? {
                    if let Err(error) = bot.handle(update).await {
                        warn!(update_id, %error, "could not handle update");
                    }
                    inbox.finish(update_id)?;
                }
                Ok::<_, anyhow::Error>(lane)
            });
        }
        if closed && running.is_empty() {
            return Ok(());
        }
        tokio::select! {
            item = input.recv(), if !closed => {
                if let Some(work) = item {
                    let lane = if let Some(message) = &work.update.message {
                        if let Some((old, new)) = message.chat_upgrade() {
                            let canonical = *upgraded.get(&old).unwrap_or(&old);
                            upgraded.insert(new, canonical);
                        }
                        Lane::Chat(*upgraded.get(&message.chat.id).unwrap_or(&message.chat.id))
                    } else {
                        Lane::Inline(work.update.update_id)
                    };
                    lanes.entry(lane).or_insert_with(|| {
                        ready.push_back(lane);
                        VecDeque::new()
                    }).push_back(work);
                } else {
                    closed = true;
                }
            },
            Some(done) = running.join_next(), if !running.is_empty() => {
                let lane = done.context("update worker stopped unexpectedly")??;
                if lanes[&lane].is_empty() {
                    lanes.remove(&lane);
                } else {
                    ready.push_back(lane);
                }
            },
        }
    }
}

struct Shutdown {
    #[cfg(unix)]
    term: tokio::signal::unix::Signal,
}

impl Shutdown {
    fn new() -> Result<Self> {
        Ok(Self {
            #[cfg(unix)]
            term: tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())?,
        })
    }

    async fn wait(&mut self) -> Result<()> {
        #[cfg(unix)]
        tokio::select! {
            result = tokio::signal::ctrl_c() => result?,
            _ = self.term.recv() => (),
        }
        #[cfg(not(unix))]
        tokio::signal::ctrl_c().await?;
        Ok(())
    }
}
