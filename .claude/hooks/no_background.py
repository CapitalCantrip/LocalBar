#!/usr/bin/env python3
import json
import sys

BLOCK_EXIT = 2
TRUE_TEXT = "true"
MESSAGE = "run it in the foreground with a longer timeout; a subagent that ends its turn does not wake for it"


def payload_from(text):
    try:
        data = json.loads(text)
    except ValueError:
        return {}
    return data if isinstance(data, dict) else {}


def is_true(value):
    return value is True or (isinstance(value, str) and value.lower() == TRUE_TEXT)


def asks_for_background(data):
    tool_input = data.get("tool_input")
    return isinstance(tool_input, dict) and is_true(tool_input.get("run_in_background"))


def main(stdin=None, stderr=None):
    stdin = stdin or sys.stdin
    stderr = stderr or sys.stderr
    if not asks_for_background(payload_from(stdin.read())):
        return 0
    print(MESSAGE, file=stderr)
    return BLOCK_EXIT


if __name__ == "__main__":
    sys.exit(main())
