#!/usr/bin/env python3
"""The smallest Cube app: print what Cube shows, send what you type.

Run Cube first (`cube` or `cube ambient`), then `python3 examples/client.py`.
A line you type is a message to Cube. While Cube waits on an approval, your
line answers it (y, n, or s where offered); while it asks a question, your
line is the answer. The protocol is in examples/README.md.
"""
import json
import os
import socket
import sys
import threading


def socket_path():
    home = os.path.expanduser("~")
    if sys.platform == "darwin":
        return os.path.join(home, "Library", "Application Support", "Cube", "cube.sock")
    runtime = os.environ.get("XDG_RUNTIME_DIR")
    if runtime:
        return os.path.join(runtime, "cube", "cube.sock")
    config = os.environ.get("XDG_CONFIG_HOME") or os.path.join(home, ".config")
    return os.path.join(config, "cube", "cube.sock")


# The protocol this client was written for (examples/README.md).
PROTOCOL = 1

status = {}


def listen(sock):
    for line in sock.makefile(encoding="utf-8"):
        event = json.loads(line)
        if event["type"] == "log":
            print(f'{event["clock"]} {event["kind"]:<7} {event["text"]}')
        elif event["type"] == "status":
            if event["state"] != status.get("state"):
                print(f'· {event["state"]}' + (f' · {event["detail"]}' if event["detail"] else ""))
            approval = event["approval"]
            if approval and approval != status.get("approval"):
                keys = "  ".join(f'[{c["key"]}] {c["label"]}' for c in approval["choices"])
                print(f'\n{approval["question"]}\n{keys}')
            status.update(event)
        elif event["type"] == "welcome" and event["protocol"] != PROTOCOL:
            print(f'! Cube speaks protocol {event["protocol"]}; this client was written for {PROTOCOL}')
        elif event["type"] == "error":
            print(f'! {event["text"]}')
    print("Cube closed the connection.")
    os._exit(0)


def main():
    sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    try:
        sock.connect(socket_path())
    except OSError as e:
        sys.exit(f"Cube isn't running, or apps can't connect: {e}")
    send = lambda message: sock.sendall((json.dumps(message) + "\n").encode())
    # Not a window, and it shows nothing itself: Cube still notifies.
    send({"type": "hello", "name": "client.py", "shows": []})
    threading.Thread(target=listen, args=(sock,), daemon=True).start()
    for line in sys.stdin:
        line = line.strip()
        if status.get("approval"):
            send({"type": "answer", "id": status["approval"]["id"], "choice": line or "n"})
        elif status.get("state") == "question":
            send({"type": "reply", "text": line})
        elif line:
            send({"type": "say", "text": line})


if __name__ == "__main__":
    main()
