#!/usr/bin/env python3
"""Write docs/config/agent.yaml: the reference agent drop-in for Vynkor Desktop.

The allowlist is made from every plugin's plugin.json in a vynkor-plugins
checkout, by one rule:
- low and medium risk: allowed;
- high risk: allowed only when the plugin asks for confirmation, so the user
  approves every call;
- critical, high without confirmation, and plugins the assistant must not
  drive (secrets, databases, sync, the voice pipeline, the agent itself):
  left out, listed in comments to opt in by hand.
Desktop's own look_* and block_* actions come first.

    python3 scripts/agent-config.py ../vynkor-plugins
"""

import json
import pathlib
import sys

ROOT = pathlib.Path(__file__).resolve().parent.parent
OUT = ROOT / "docs/config/agent.yaml"

DESKTOP = [
    "look_get", "look_change", "look_undo",
    "block_guide", "block_presets", "block_add", "block_sources", "block_list",
    "block_get", "block_put", "block_update", "block_refresh", "block_remove",
    "automation_event_allow", "plugin_settings_get", "plugin_settings_set",
]

# plugins that are plumbing for other plugins or for the app, not tools for
# the model; the desktop drives them itself
INTERNAL = {
    "agent": "the agent itself (goals, memory, tools admin)",
    "ai": "model calls; the agent reaches it on its own",
    "secrets": "the key vault",
    "database": "storage other plugins use",
    "vector-db": "embeddings other plugins use",
    "sync": "device sync",
    "sync-client": "device sync",
    "cloud-sync": "backups",
    "daemon": "background service control",
    "indexer": "the search index builder",
    "presence": "device presence",
    "hotkey": "global shortcuts",
    "mic": "the microphone, driven by the voice pipeline",
    "stt": "speech to text, driven by the voice pipeline",
    "tts": "text to speech, driven by the voice pipeline",
    "speech": "the voice pipeline",
    "telegram-bot": "the Telegram bot front end",
}

# the agent drops these whatever the allowlist says (tools.rs)
HARD_DENIED = {
    "chat_turn_append", "chat_session_resolve", "chat_sync", "chat_session_update",
    "chat_delete", "chat_recall", "chat_review_apply",
    "goal_start", "goal_resume", "goal_delete", "goal_cancel",
    "memory_forget_session", "memory_clear",
}


def classify(plugins_dir):
    allowed, held = [], []
    for f in sorted(pathlib.Path(plugins_dir, "plugins").glob("*/plugin.json")):
        p = json.loads(f.read_text())
        pid = p["plugin_id"]
        names_ok, names_held = [], []
        for a in p.get("actions") or []:
            name, risk = a["name"], a.get("risk", "low")
            conf = bool(a.get("requires_confirmation"))
            if name in HARD_DENIED:
                continue
            if pid in INTERNAL:
                names_held.append((name, risk, INTERNAL[pid]))
            elif risk in ("low", "medium") or (risk == "high" and conf):
                names_ok.append(name)
            elif risk == "high":
                names_held.append((name, risk, "high risk without confirmation"))
            else:
                names_held.append((name, risk, f"{risk} risk"))
        if names_ok:
            allowed.append((pid, names_ok))
        held.extend((pid, *h) for h in names_held)
    return allowed, held


HEADER = """\
# Reference agent drop-in for Vynkor Desktop: ~/.config/vyn/plugins.d/agent.yaml
#
# Made by scripts/agent-config.py from the plugins' own manifests. The rule:
# low and medium risk actions are allowed; high risk only when the plugin asks
# the user to confirm each call; critical ones and plugins the assistant must
# not drive are left out (listed at the end, to opt in by hand).
#
# Paired phones add their own actions named `<device>.<capability>` (e.g.
# `my-phone.battery`); append the ones you want, they are not in any manifest.
#
# Keep the `binary:` line vynm wrote for you. After editing, restart the agent
# so it reads the new env: `vynkor-desktop ctl plugins restart agent`.

id: agent
binary: /home/YOU/.local/lib/vyn/plugins/agent/agent
restart: on-failure
max_restarts: 5
sandbox: false
env:
  # What the assistant may call. Default-deny: anything not listed here is
  # never dispatched, whatever a plugin offers. One plugin per line; the
  # spaces after commas are ignored.
  - >-
"""

AI = """\

  # --- The model --------------------------------------------------------------
  # Every call goes through the ai plugin. Pick one block; a key is never
  # written here, only the name of the env var that holds it (the ai plugin
  # must list it in AI_PLUGIN_ALLOWED_KEY_ENVS, and the network plugin must
  # allow the host).
  #
  # Local, free, offline (Ollama: `ollama pull qwen3:8b`):
  - AGENT_PLUGIN_AI_PROVIDER=openai
  - AGENT_PLUGIN_AI_BASE_URL=http://localhost:11434/v1
  - AGENT_PLUGIN_AI_MODEL=qwen3:8b
  - AGENT_PLUGIN_AI_TIMEOUT_MS=120000
  #
  # Groq (free tier: about 1000 requests a day, very fast):
  # - AGENT_PLUGIN_AI_BASE_URL=https://api.groq.com/openai/v1
  # - AGENT_PLUGIN_AI_MODEL=openai/gpt-oss-120b
  # - AGENT_PLUGIN_AI_API_KEY_ENV=GROQ_API_KEY
  #
  # Google Gemini (free tier; free prompts may be used to train models):
  # - AGENT_PLUGIN_AI_BASE_URL=https://generativelanguage.googleapis.com/v1beta/openai
  # - AGENT_PLUGIN_AI_MODEL=gemini-flash-latest
  # - AGENT_PLUGIN_AI_API_KEY_ENV=GEMINI_API_KEY
  #
  # OpenRouter (any model id ending in :free; 50 requests a day):
  # - AGENT_PLUGIN_AI_BASE_URL=https://openrouter.ai/api/v1
  # - AGENT_PLUGIN_AI_MODEL=<a model id ending in :free>
  # - AGENT_PLUGIN_AI_API_KEY_ENV=OPENROUTER_API_KEY
  #
  # Anthropic (paid; best at writing blocks):
  # - AGENT_PLUGIN_AI_PROVIDER=anthropic
  # - AGENT_PLUGIN_AI_MODEL=<a Claude model id>
  # - AGENT_PLUGIN_AI_API_KEY_ENV=ANTHROPIC_API_KEY
  #
  # Or a named profile of the ai plugin instead of the lines above:
  # - AGENT_PLUGIN_AI_AGENT_ID=host-assistant
  #
  # block_put sends a whole Slint file; give the answer room:
  - AGENT_PLUGIN_AI_MAX_TOKENS=4096

  # --- The loop -----------------------------------------------------------------
  # Writing a block takes a few steps: guide, sources, put, maybe a fix.
  - AGENT_PLUGIN_MAX_STEPS=10
  - AGENT_PLUGIN_HISTORY_TURNS=6
  - AGENT_PLUGIN_SMALL_TALK=on
  - AGENT_PLUGIN_MEMORY=off
  - AGENT_PLUGIN_ROUTINES=off
"""


def main():
    plugins = sys.argv[1] if len(sys.argv) > 1 else str(ROOT.parent / "vynkor-plugins")
    allowed, held = classify(plugins)
    rows = [("desktop", DESKTOP)] + allowed
    lines = [HEADER]
    for i, (pid, names) in enumerate(rows):
        lead = "AGENT_PLUGIN_ALLOWED_ACTIONS=" if i == 0 else ""
        tail = "" if i == len(rows) - 1 else ","
        lines.append(f"    {lead}{','.join(names)}{tail}\n")
    lines.append(AI)
    lines.append("\n# --- Left out (add to the list above to allow) " + "-" * 31 + "\n")
    lines.append(f"# {'action':<28} {'plugin':<14} {'risk':<9} why\n")
    for pid, name, risk, why in held:
        lines.append(f"# {name:<28} {pid:<14} {risk:<9} {why}\n")
    OUT.parent.mkdir(parents=True, exist_ok=True)
    OUT.write_text("".join(lines))
    total = sum(len(n) for _, n in rows)
    print(f"{OUT.relative_to(ROOT)}: {total} allowed in {len(rows)} groups, {len(held)} left out")


if __name__ == "__main__":
    main()
