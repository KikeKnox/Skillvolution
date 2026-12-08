"""Run one prompt through an isolated OpenCode CLI call and return GPT's text."""
import json
import subprocess
import tempfile
from pathlib import Path

MODEL = "openai/gpt-6-astra"
TIMEOUT_SECONDS = 300
RETRIES = 2


def _answer_text(stream: str) -> str:
    texts = []
    for line in stream.splitlines():
        try:
            event = json.loads(line)
        except json.JSONDecodeError:
            continue
        if event.get("type") == "text":
            texts.append(event["part"]["text"])
    return "".join(texts)


def run_gpt(prompt: str, attachments: list[Path]) -> str:
    """Raise RuntimeError if every attempt fails or returns no text."""
    last_error = ""
    for _ in range(1 + RETRIES):
        # Fresh empty config and working dirs per call: nothing from the repo or the
        # user's OpenCode setup can leak into the model's context.
        with tempfile.TemporaryDirectory() as config, tempfile.TemporaryDirectory() as cwd:
            command = ["env", f"XDG_CONFIG_HOME={config}", "opencode", "run", "--standalone",
                       "--model", MODEL, "--format", "json"]
            for path in attachments:
                command += ["--file", str(path)]
            command.append(prompt)
            try:
                done = subprocess.run(command, cwd=cwd, capture_output=True, text=True, stdin=subprocess.DEVNULL,
                                      timeout=TIMEOUT_SECONDS)
            except subprocess.TimeoutExpired:
                last_error = "timeout"
                continue
        text = _answer_text(done.stdout)
        if done.returncode == 0 and text:
            return text
        last_error = f"exit {done.returncode}: {(done.stderr or done.stdout)[-500:]}"
    raise RuntimeError(last_error)
