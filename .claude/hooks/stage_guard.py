#!/usr/bin/env python3
import json
import os
import re
import shlex
import subprocess
import sys

BLOCK_EXIT = 2
SEPARATORS = {"&&", "||", ";", "|", "&", "(", ")"}
JOINED_SEPARATORS = re.compile(r"[;&|()]{2,}")
QUOTED_JOINED_OR_STRAY = re.compile(
    r"""\$'(?P<dollar_quoted>(?:\\.|[^'\\])*)'"""
    r"""|\\.|'[^']*'|"(?:\\.|[^"\\])*\""""
    r"""|(?P<joined>(?<![()])\)(?=[;&|])|[;&|](?=\((?![()])))"""
    r"""|(?P<stray>['"\\])""", re.DOTALL)
GIT_OPTIONS_WITH_VALUE = {"-C", "-c", "--git-dir", "--work-tree", "--namespace", "--exec-path"}
BULK_ADD_ARGS = {"-A", "--all", "-u", "--update", "--no-ignore-removal", ".", "./", ":/", ":.", "*"}
BULK_ADD_LETTERS = set("Au")
BULK_COMMIT_ARGS = {"-a", "--all"}
COMMIT_LETTERS_WITH_VALUE = set("mFCct")
ADD_SUBCOMMANDS = {"add", "stage"}
LISTED_FILES = 30
STATUS_PREFIX = 3

MESSAGE = (
    "Blocked by the stage guard: `{segment}` stages every changed file, which sweeps in "
    "build output and other sessions' unfinished work. Stage the files this change touched, "
    "by name: git add path/to/one path/to/two"
)


def marked(match):
    if match["dollar_quoted"] is not None:
        return shlex.quote(match["dollar_quoted"])
    if match["joined"]:
        return match[0] + " "
    return "\\" + match[0] if match["stray"] else match[0]


def words(text):
    lexer = shlex.shlex(QUOTED_JOINED_OR_STRAY.sub(marked, text), posix=True, punctuation_chars=";&|()")
    lexer.whitespace_split = True
    lexer.commenters = ""
    return list(lexer)


def has_a_stray_quote(text):
    return any(match["stray"] for match in QUOTED_JOINED_OR_STRAY.finditer(text))


def tokens(command):
    one_line = command.replace("\n", " ; ")
    if not has_a_stray_quote(one_line):
        return words(one_line)
    return [token for line in command.split("\n") for token in (*words(line), ";")]


def split_at(is_separator, words_and_separators):
    part = []
    for token in words_and_separators:
        if is_separator(token):
            yield part
            part = []
        else:
            part.append(token)
    yield part


def segments(command):
    return split_at(SEPARATORS.__contains__, tokens(command))


def is_git(token):
    return token == "git" or token.endswith("/git")


def git_arguments(segment):
    for index, token in enumerate(segment):
        if is_git(token):
            return skip_git_options(segment[index + 1:])
    return []


def skip_git_options(rest):
    index = 0
    while index < len(rest) and rest[index].startswith("-"):
        index += 2 if rest[index] in GIT_OPTIONS_WITH_VALUE else 1
    return rest[index:]


def short_cluster(arg):
    return arg.startswith("-") and not arg.startswith("--") and len(arg) > 1


def bulk_add(args):
    for arg in args:
        if arg == "--":
            continue
        if arg in BULK_ADD_ARGS or (short_cluster(arg) and BULK_ADD_LETTERS & set(arg[1:])):
            return True
    return False


def cluster_has_all(arg):
    for letter in arg[1:]:
        if letter == "a":
            return True
        if letter in COMMIT_LETTERS_WITH_VALUE:
            return False
    return False


def takes_separate_value(arg):
    value_letters = [index for index, letter in enumerate(arg) if letter in COMMIT_LETTERS_WITH_VALUE]
    return short_cluster(arg) and value_letters[:1] == [len(arg) - 1]


def bulk_commit(args):
    skip = False
    for arg in args:
        if skip:
            skip = False
        elif arg == "--":
            return False
        elif arg in BULK_COMMIT_ARGS or (short_cluster(arg) and cluster_has_all(arg)):
            return True
        else:
            skip = takes_separate_value(arg)
    return False


def stages_everything(segment):
    args = git_arguments(segment)
    if not args:
        return False
    if args[0] in ADD_SUBCOMMANDS:
        return bulk_add(args[1:])
    if args[0] == "commit":
        return bulk_commit(args[1:])
    return False


def whole_then_parts(segment):
    yield segment
    yield from split_at(JOINED_SEPARATORS.fullmatch, segment)


def staging_part(segment):
    return next((part for part in whole_then_parts(segment) if stages_everything(part)), None)


def moved_to(directory, segment):
    if not segment or segment[0] != "cd":
        return directory
    target = segment[1] if len(segment) > 1 else "~"
    return os.path.join(directory, os.path.expanduser(target))


def git_directory(directory, segment):
    for index, token in enumerate(segment[:-1]):
        if token == "-C":
            return os.path.join(directory, os.path.expanduser(segment[index + 1]))
    return directory


def blocked_segment(command, cwd=""):
    directory = cwd
    for segment in segments(command):
        part = staging_part(segment)
        if part is not None:
            return part, git_directory(directory, part)
        directory = moved_to(directory, segment)
    return None, directory


def payload_from(text):
    try:
        data = json.loads(text)
    except ValueError:
        return {}
    return data if isinstance(data, dict) else {}


def command_from(data):
    command = data.get("tool_input", {}).get("command")
    return command if isinstance(command, str) else ""


def git_status(cwd):
    try:
        result = subprocess.run(
            ["git", "status", "--porcelain", "--untracked-files=all"],
            cwd=cwd or None, capture_output=True, text=True, timeout=5)
    except (OSError, subprocess.SubprocessError):
        return []
    return [line[STATUS_PREFIX:] for line in result.stdout.splitlines() if len(line) > STATUS_PREFIX]


def named_paths(segment):
    args = git_arguments(segment)
    if not args or args[0] not in ADD_SUBCOMMANDS:
        return []
    return [arg.rstrip("/") for arg in args[1:] if not arg.startswith("-") and arg not in BULK_ADD_ARGS]


def under(path, prefixes):
    return not prefixes or any(path == p or path.startswith(p + "/") for p in prefixes)


def changed_listing(segment, files):
    prefixes = named_paths(segment)
    matching = [path for path in files if under(path, prefixes)]
    if not matching:
        return ""
    shown = "\n".join("  " + path for path in matching[:LISTED_FILES])
    more = len(matching) - LISTED_FILES
    tail = f"\n  … and {more} more" if more > 0 else ""
    return f"\nChanged files it would have staged; pick only this change's:\n{shown}{tail}"


def main(stdin=None, stderr=None, status=git_status):
    stdin = stdin or sys.stdin
    stderr = stderr or sys.stderr
    data = payload_from(stdin.read())
    segment, directory = blocked_segment(command_from(data), data.get("cwd") or os.getcwd())
    if segment is None:
        return 0
    listing = changed_listing(segment, status(directory))
    print(MESSAGE.format(segment=" ".join(segment)) + listing, file=stderr)
    return BLOCK_EXIT


if __name__ == "__main__":
    sys.exit(main())
