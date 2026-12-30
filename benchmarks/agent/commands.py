import subprocess

for cmd in [["git", "--version"], ["ls", "/nope"], ["sleep", "5"]]:
    try:
        r = subprocess.run(cmd, capture_output=True, text=True, timeout=0.2)
        status = "ok" if r.returncode == 0 else "failed"
    except subprocess.TimeoutExpired:
        status = "timeout"
    print(cmd[0], status)
