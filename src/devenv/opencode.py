"""Import one OpenAI grant in an isolated OpenCode v2 home."""
import json
import os
import subprocess
import sys

grant = json.load(sys.stdin)
value = dict(type="oauth", methodID="chatgpt-headless", access=grant["access"],
             expires=grant["expires"] * 1000, refresh="", metadata={"accountId": grant["account"]})
entry = dict(id="cred_" + os.urandom(13).hex(), integrationID="openai",
             label="dock", active=True, value=value)
sys.exit(subprocess.run([sys.argv[1], "auth", "import", "--standalone"],
                        input=json.dumps([entry]).encode()).returncode)
