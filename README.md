# FOSCBot

Rust rewrite of [FOSC’s Telegram bot](https://github.com/elementh/foscbot). One process, durable SQLite state, no inbound port. `/help` lists commands; inline mode shares FOSC links.

## Run with Docker Compose

Install Docker with the Compose plugin, then download the repository:

```sh
git clone https://github.com/linuxct/robofosbo.git
cd robofosbo
test -e .env || (umask 077; cp .env.example .env)
```

Open `.env` and set `TELEGRAM_TOKEN` to the token from BotFather. That's the only required setting. For FOSC Gemma 4, uncomment the four `OPENAI_*` lines and fill in `OPENAI_API_KEY`.

Stop any other bot using the same Telegram token, then start the [published-image example](compose.ghcr.yaml):

```sh
docker compose -f compose.ghcr.yaml up -d
docker compose -f compose.ghcr.yaml logs -f foscbot
```

Look for `Telegram accepted the first update poll`. `Ctrl+C` exits the log view, not the bot. If the image pull is denied, run `docker login ghcr.io -u YOUR_GITHUB_USERNAME` and use a GitHub classic PAT with `read:packages` as the password.

The sample keeps SQLite in the `foscbot-data` volume. To update the running bot, use `docker compose -f compose.ghcr.yaml up -d --pull always --force-recreate foscbot`. `/check` reports the commit of a published image so you can verify the restart. To stop the bot without deleting its data, use `docker compose -f compose.ghcr.yaml stop`.

For development, `docker compose up --build -d` builds from this checkout instead. You can also set `TELEGRAM_TOKEN` in the shell and run `cargo run --locked --release` with Rust 1.95 or later.

In BotFather, enable inline mode (`/setinline`). For ordinary group reactions, turn off group privacy (`/setprivacy` → **Disable**) and remove/re-add the bot to existing groups. A group admin bot also receives ordinary messages. DMs and addressed commands do not need group privacy changes.

Plain-text triggers, stickers, Bottom decoding, `/repeat`, and local media commands do not need an inference provider. `/silence` mutes reactions, not commands. Any group member can change that group's bot settings, shared memory, and generated commands; personal `/insight` data still belongs to the account that created it. Use `/yapping` to toggle longer answers, or `/yapping on`, `/yapping off`, or `/yapping status`.

| Variable | Purpose |
| --- | --- |
| `TELEGRAM_TOKEN` | Required BotFather token. |
| `FOSCBOT_DATA` | SQLite directory; defaults to `./data` locally, `/data` in the container. Keep it on persistent storage. |
| `FOSCBOT_ASSETS` | Media directory; defaults to `./assets` locally, `/app/assets` in the container. |
| `FOSCBOT_RULES` | Optional path inside the container to a read-only JSON rules file. See the K3s mount below. |
| `FOSCBOT_TAKE_OVER_WEBHOOK` | `1` permits removing an existing webhook without dropping pending updates. Leave unset during normal operation. |
| `OPENAI_API_KEY`, `OPENAI_MODEL` | Set both to enable AI. To disable inference, omit all `OPENAI_*` keys. |
| `OPENAI_BASE_URL` | Optional HTTPS OpenAI-compatible API base ending at the API prefix (e.g. `https://api.openai.com/v1`). |
| `OPENAI_REASONING_EFFORT` | Optional reasoning effort for models that support it. Use `none` with FOSC’s Gemma 4 so hidden reasoning cannot consume the answer budget. Leave unset to use the provider default. |
| `GIPHY_API_KEY` | Enables `/gif`; search terms are sent to Giphy. |
| `RUST_LOG` | Optional tracing filter; defaults to `foscbot=info`. |

## GitHub images

The [Container image workflow](https://github.com/linuxct/robofosbo/actions/workflows/image.yml) builds every commit reported in each push, including batched pushes, on native `linux/amd64` and `linux/arm64` runners. It publishes the combined image at `ghcr.io/linuxct/robofosbo:sha-<full Git commit>` and promotes the current default branch to `:latest` after both architectures pass the container smoke test. Publishing uses GitHub's automatic `GITHUB_TOKEN` with package write access. No bot secrets or CI registry PAT are needed.

## Deploy with Argo CD on K3s

Prerequisites: a K3s cluster with the `local-path` StorageClass, an Argo CD installation in namespace `argocd`, and `kubectl` pointing at that cluster. Confirm the image workflow succeeded before syncing. The Git repository is public; no Argo CD repository credential is needed.

1. **Runtime secrets.** Create the namespace and `robofosbo-env` Secret from a private `KEY=value` file outside Git. Set `TELEGRAM_TOKEN` at minimum. For FOSC Gemma 4, also set `OPENAI_API_KEY`, `OPENAI_MODEL=crstian-gemma4` (or the ID your key sees at `/v1/models`), `OPENAI_BASE_URL=https://ai.fosc.cloud/v1`, and `OPENAI_REASONING_EFFORT=none`. Optional keys are listed above. Leave `FOSCBOT_DATA` and `FOSCBOT_ASSETS` unset to use the deployment's `/data` and `/app/assets`.

   ```sh
   kubectl create namespace robofosbo --dry-run=client -o yaml | kubectl apply -f -
   # Replace the path with your private env file; don't commit it.
   kubectl -n robofosbo create secret generic robofosbo-env \
     --from-env-file=/secure/path/robofosbo.env --dry-run=client -o yaml \
     | kubectl apply --server-side -f -
   ```

2. **Registry pull access.** GHCR packages can be private even for public repos. For a private package, create `robofosbo-ghcr` in the same namespace using a GitHub **classic PAT** with `read:packages` from an account that can read the package. This Bash example uses `jq` and keeps the PAT out of command arguments:

   ```bash
   read -rp 'GitHub username: ' ghcr_user
   read -rsp 'GHCR read token: ' ghcr_pat; printf '\n'
   registry_auth=$(mktemp)
   printf '%s\n' "$ghcr_pat" | jq -Rc --arg user "$ghcr_user" \
     '{auths:{"ghcr.io":{auth:(($user + ":" + .) | @base64)}}}' > "$registry_auth"
   unset ghcr_pat
   kubectl -n robofosbo create secret generic robofosbo-ghcr \
     --type=kubernetes.io/dockerconfigjson --from-file=.dockerconfigjson="$registry_auth" \
     --dry-run=client -o yaml | kubectl apply --server-side -f -
   rm -f "$registry_auth"
   ```

   If you make the package public, remove the `imagePullSecrets` entry from the workload in your GitOps overlay and skip the pull Secret. A secret manager can provision the same named Secrets instead of these commands. Neither Secret is owned or pruned by Argo CD.

3. **Storage and cutover.** [`deploy/k3s`](deploy/k3s) runs one non-root replica (`10001:10001`) using `Recreate`, with a `1Gi` PVC mounted at `/data`. Keep the PVC on storage writable by UID/GID `10001`; K3s `local-path` pins it to one node. Back up `/data` with the bot stopped, and don't delete the claim when upgrading. **Stop the Docker Compose or .NET instance first** if using the same bot token. For a legacy webhook, use `FOSCBOT_TAKE_OVER_WEBHOOK=1` for the cutover only.

4. **Sync.** Apply the Application from this checkout, then sync `robofosbo` in the Argo CD UI or with the authenticated `argocd` CLI:

   ```sh
   kubectl apply -f deploy/argocd/application.yaml
   argocd app sync robofosbo
   kubectl -n robofosbo rollout status deployment/robofosbo --timeout=120s
   kubectl -n robofosbo logs -f deployment/robofosbo
   ```

   Success is `Telegram accepted the first update poll`. The bot uses outbound HTTPS, not a Service, Ingress, or webhook. Allow DNS and outbound HTTPS to Telegram, your inference provider, and any optional services you enable.

**Updates and rollback.** Set `images.newTag` in [`deploy/k3s/kustomization.yaml`](deploy/k3s/kustomization.yaml) to a successfully published `sha-…`, push the manifest change, then sync. Use the previous published tag to roll back. New image builds do not restart a live pod automatically. If you use `latest`, syncing an unchanged manifest does not replace the pod; run `kubectl -n robofosbo rollout restart deployment/robofosbo` and verify the build in `/check`. A secret rotation also needs a restart. If replies appear to come from different versions, stop other containers or services using the same bot token before restarting.

**Optional JSON rules.** Create the `robofosbo-rules` ConfigMap in namespace `robofosbo` with `kubectl -n robofosbo create configmap robofosbo-rules --from-file=rules.json=/path/to/rules.json`. Set `FOSCBOT_RULES=/etc/robofosbo/rules.json` in `robofosbo-env` and restart. Without this setting, the mounted rules are not read.

## Replace the previous bot

1. Stop the previous deployment and any other pollers for this token.
2. Start this bot with `FOSCBOT_TAKE_OVER_WEBHOOK=1` if the old deployment used webhooks. Remove the flag after cutover. No public endpoint, ingress, or `BOT_URL` is needed.
3. Keep **one active poller per token** and a persistent writable data directory. Wait for `Telegram accepted the first update poll` in `docker compose logs foscbot`. A `409` about another poller means the old instance must be stopped before cutover.
4. Smoke-test `/help`, `/nope`, an inline query, and a plain-text group trigger. Legacy sticker IDs can be accepted or rejected by Telegram under a different bot identity; verify the packs you use. Rollback: stop this process first, then restart the old deployment.

Updates run in order within a chat and concurrently across chats. Telegram updates are acknowledged only after the inbox commits them to SQLite. Unstarted work survives a restart. In-flight work with an ambiguous send is not replayed; delivery is not exactly-once. SIGINT/SIGTERM allow up to 20 seconds to drain queued work.

### Bring over legacy custom commands

The rewrite does not connect to the legacy PostgreSQL database. To recover chat-scoped phantom definitions, run `psql -XqAt -v ON_ERROR_STOP=1 -f tools/export-legacy-rules.sql > rules.json` against the old database and point `FOSCBOT_RULES` to that file. No chat history, user memories, or user fallback records are exported. You can define static aliases and selected per-chat fallbacks in the same JSON format:

```json
{
  "aliases": [{"chat_id": -100123, "name": "links", "kind": "static", "text": "https://fosc.space/"}],
  "fallbacks": [{"chat_id": -100123, "user_id": 123456789, "probability": 0.01, "replies": ["Acho."]}]
}
```

## Inference and privacy

- AI requests queue instead of using a cooldown. Replies run in order within a chat so follow-ups see the previous exchange. Across chats, requests wait for one of four inference slots; the provider timeout starts when the request is sent, not while it is queued.
- Mention **Fosbo** or reply to the bot: Fosbo shares recent dialogue across people in the same group topic. It keeps up to five recent exchanges and forgets them after 15 minutes without a message in that conversation. Private profile data and personalized replies aren't reused for other people. `/conversation off` clears recent history and pauses use of saved memory and in-chat learning. Name calls and `/ask` still work. `/ask` doesn't use recent history or saved in-chat memory.
- AI replies and draft previews render simple bold and code as native Telegram formatting, including LaTeX-style text wrappers the model sometimes emits. Exact copies and static replies keep their markup as text.
- In groups, the shared persona and room's tone take priority over a single member's profile. An addressed contextual reply can include short, recent excerpts from other members of that topic: one per speaker, at least two speakers, and no profile data or quoted messages in those excerpts. These samples expire after 30 minutes and don't trigger background AI. `/conversation off` clears and disables them for the chat; `/insight local off` removes your excerpts and keeps your messages out of future samples.
- **Shared chat memory:** any member can say `Fosbo, your name is Chafa`, `Fosbo, remember that game night is Thursday`, or use `/memory remember <note>`. Fosbo can use the nickname and recent shared notes in ordinary replies. `/memory` lists what's saved in this chat. It stays in `foscbot.sqlite3` across restarts.
- If you disabled context before the default changed, use `/conversation off` again. The old default-off behavior did not save an explicit off setting.
- Unaddressed group messages don't trigger AI by default. Use `/conversation classic` to restore the .NET interjection odds: the chance increases with eligible messages since the last AI reply (normal tipping point 600; unhinged tipping point 1). In this mode, the triggering group message goes to the AI provider. `/conversation on` returns to addressed-only inference; `/ambient off` also suppresses interjections.
- **Banter is on by default.** Try `Fosbo, go off the rails` or taunt the bot, then follow up with `try harder`. Clear taunts and chaos requests use Gemma's maximum temperature (`2.0`) and a fresh improv direction. The .NET prompt supplies the “cold coffee, warm chat” voice: familiar, deadpan until it goes feral, with four rotating personas. Escalating follow-ups use recent exchanges with you in that topic. Ordinary questions and free-form literal requests keep the normal sampling settings. Roasts may answer insults in kind, however strong, slurs included. Any member can use `/banter off` to disable banter and stop any loop.
- **Chat-wide unhinged mode:** `/setunhinged on` gives every generated reply in this chat the profane, surreal voice and Gemma's `2.0` temperature. It doesn't wait for a taunt: ordinary questions, `/ask`, classic interjections, and generated command replies are included. Exact repeats, fixed command outputs, and saved insight stay as-is. `/setunhinged off` restores the usual reply style without changing your chat persona or memory; `/setunhinged status` and `/check` show the setting.
- `/invent <name> [prompt]` creates a chat-scoped phantom persona. Use `/invent /forecast Give an absurd weather report with unbleeped swearing` and then `/forecast train delays`. Each call writes a fresh reply using the saved prompt or generated persona as inspiration and the current arguments or quoted message as context. Older phantoms work the same way without having to recreate them. Use `/repeat` for literal text. With `/phantoms on`, an unknown command like `/snackrate pizza` can invent a persona and reply when Telegram delivers it to Fosbo. Phantoms write fictional replies, not settings or actions; declined inventions aren't saved. `/phantoms off` stops automatic creation without removing saved commands. `/aliases` lists imported and generated commands. `/purgephantoms` deletes generated commands in the current chat only; `/purgephantoms /name` removes one.
- **Private cross-chat insight** is on by default for messages you send Fosbo, not the rest of the group conversation. It builds a private summary from samples sent to the AI provider. `/insight on` also includes your unaddressed messages where Fosbo can see them. View or refresh the summary in a DM, or use `/insight yolo` to display it in a group. `/insight personalize on` in a DM separately opts your AI replies into using that summary; `/insight personalize off` stops that use. `/insight off` disables both kinds of user memory and erases what Fosbo saved.
- Don't save secrets. The inference provider receives context that applies to the turn and may retain it; clearing local data does not delete provider copies. Fosbo has no executable commands or model tools. GIF search uses a separate `GIPHY_API_KEY`; `/quote` and `/matalo` use their original public services.

## Chat memory

- **Reminders:** `Fosbo, remind me to check the oven in a few minutes` schedules one message. `Fosbo, remember the birthday for @friend on 26 September` schedules a yearly reminder. The bot confirms the exact time; date-only reminders use 09:00. `/memory timezone Europe/Madrid` sets the chat's default for new reminders (UTC until changed). Existing reminders keep their time zone. Forum reminders go to the original topic. If Fosbo is offline, it catches up on pending reminders when it restarts, sending a missed yearly reminder once rather than replaying each missed year.
- Telegram rate limits and connection failures are retried. A reminder can be delivered twice if Telegram accepted it but the bot didn't receive the acknowledgment. Permanent delivery errors appear in `/memory items`.
- **Facts about members:** `Fosbo, remember that @friend is the square man`. Ask `Fosbo, who am I?` about your own saved chat facts, or reply to a member with `Fosbo, what do you remember about them?`. Fosbo uses the Telegram account in the message or reply to look up that person's facts. These are shared chat anecdotes, separate from private `/insight`.
- **Saved text and media:** Reply `Fosbo, save this` to a message, or say it first and send the item within five minutes in the same topic. Fosbo stores text, stickers, GIFs, videos, photos, and other common Telegram files using their reusable file IDs; it won't save content Telegram marks as protected. In about one in 200 eligible replies, Fosbo picks a saved item from that chat and sends it afterward. `/ambient off` disables replays; `/conversation off` also stops member facts being used in replies.
- **Recall:** Ask `Fosbo, what are your memories?` for a playful retelling of this chat's saved notes, nickname, reminders, member facts, and replay items. Private insight isn't included. IDs and reminder times come from the saved list. If inference fails, Fosbo shows the plain inventory; `/memory` and `/memory items` stay plain, and `/ask` stays standalone.
- **Recall a specific detail:** Reply `Fosbo, remember this` to a message saying `Your pronouns are L/MAO`, then ask `Fosbo, what are your pronouns?` later. Addressed questions look for relevant text in this chat's saved notes, reminders, member facts, and replays, even after recent dialogue expires. This does not send the original attachment or search private insight. `/ask` and `/conversation off` don't use saved chat memory.
- **Forget:** Say `Fosbo, forget m3`, `Fosbo, I don't need the oven reminder anymore`, or reply `Fosbo, forget this` to a save confirmation, reminder, replay, or response that used a member fact. If Fosbo can't identify a single memory, use `/memory forget <ID>`. Old note numbers still work; the list shows the new `m` IDs. Deleting a reminder cancels future occurrences, not Telegram messages already posted. `/reset` leaves shared memory alone; `/clear` erases it and resets the persona. Deletion never changes another chat or anyone's private insight.

Natural-language reminders, member facts, and deletion by description use the configured inference provider. `/memory add <request>` explicitly asks for save interpretation; `/memory save` and forgetting by ID or by reply also work without inference.

Member-fact and replay confirmations can include a short AI-generated quip. The saved fact and removal instructions stay exact; replayed text and media aren't sent to inference for the confirmation. If the quip isn't available, Fosbo still confirms the save.

**Personal preferences:** `Fosbo, I prefer short replies` or `Fosbo, remember that I prefer Fedora` saves a preference in your local insight. It can guide your later replies in that chat without changing the group's voice or appearing in shared `/memory` listings. `/conversation off` pauses contextual replies; `/insight local off` erases your local facts and opinions in all chats. `/insight local show` posts your own saved insight in the current chat.

## Development

```sh
cargo fmt --all -- --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
```

Tests use an in-process Telegram API peer; no token or external network needed after Cargo dependencies are installed. GPL-3.0-or-later, following the original project by Lucas Maximiliano Marino, LinuxCT and the FOSC community.
