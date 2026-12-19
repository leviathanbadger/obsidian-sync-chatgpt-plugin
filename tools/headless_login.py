"""Sign in to Obsidian Headless for one vault using a fresh Docker session."""
import argparse
from functools import cache
from pathlib import Path
import re
import subprocess
import sys
import tempfile

import deploy

SECRETS = deploy.ROOT / "secrets.yaml"
AUTH_FIELDS = {"email", "password", "mfa", "authToken"}


def login():
    image = deploy.build("obsidian-mcp-headless", deploy.ROOT / "tools/headless")
    # Only ob login sees interactive input. No host mounts or existing sessions.
    container = subprocess.check_output([
        *deploy.DOCKER, "run", "-d", "--rm", "--read-only", "--log-driver=none",
        "--cap-drop=ALL", "--security-opt=no-new-privileges", "--init",
        "--tmpfs", "/state:rw,noexec,nosuid,nodev,uid=1000,gid=1000,mode=0700",
        "--tmpfs", "/tmp", "--entrypoint", "sleep", image, "600",
    ], text=True).strip()
    try:
        subprocess.run([*deploy.DOCKER, "exec", "-it", container, "ob", "login"], check=True)
        token = subprocess.check_output([
            *deploy.DOCKER, "exec", container, "cat", "/state/.config/obsidian-headless/auth_token",
        ], stderr=subprocess.DEVNULL, text=True).strip()
        if not re.fullmatch(r"[!-~]+", token):
            sys.exit("Headless did not return a usable session.")
        return token
    finally:
        # Logout would invalidate the session we just created.
        subprocess.run([*deploy.DOCKER, "rm", "-f", container], stdout=subprocess.DEVNULL, check=True)


@cache
def yaml_parser():
    sys.path.insert(0, str(deploy.ROOT / "target/token-helper"))
    try:
        import yaml
        if not hasattr(yaml, "SafeLoader"):
            raise ImportError
    except ImportError:
        sys.exit("Install the YAML parser first with python -m pip install "
                 "--target target/token-helper PyYAML==6.0.3")
    return yaml


def entries(text):
    """Locate only the authentication lines, leaving other YAML byte-for-byte intact."""
    yaml = yaml_parser()

    def mapping(node):
        if not isinstance(node, yaml.MappingNode) or node.flow_style:
            raise ValueError
        fields = {key.value: (key, value) for key, value in node.value}
        if len(fields) != len(node.value):
            raise ValueError
        return fields

    try:
        if any(isinstance(t, (yaml.tokens.AnchorToken, yaml.tokens.AliasToken))
               for t in yaml.scan(text)):
            raise ValueError
        result = {}
        seen = set()
        for doc in yaml.compose_all(text, Loader=yaml.SafeLoader):
            root = mapping(doc)
            meta = mapping(root["metadata"][1])
            name = meta["name"][1].value
            if (root["kind"][1].value != "Secret" or meta["namespace"][1].value != "mcp"
                    or not re.fullmatch(r"[a-z0-9][-a-z0-9.]*", name) or name in seen
                    or "data" in root):
                raise ValueError
            fields = mapping(root["stringData"][1])
            seen.add(name)
            if set(fields) == {"apiKey"}:
                continue  # Shared analysis credentials are never login targets.
            lines = []
            for key in AUTH_FIELDS.intersection(fields):
                start, end = fields[key]
                if (not isinstance(end, yaml.ScalarNode) or
                        start.start_mark.line != end.end_mark.line):
                    raise ValueError
                lines.append(start.start_mark.line)
            if not lines or "remoteVaultId" not in fields:
                raise ValueError
            result[name] = sorted(lines)
        if not result:
            raise ValueError
        return result
    except (yaml.YAMLError, KeyError, ValueError, TypeError):
        # A parser error can contain the entire offending credential line.
        sys.exit("Expected unique mcp Secret documents like secrets.example.yaml, "
                 "with single-line authentication fields and no YAML aliases.")


def token_line(token):
    return "authToken: '" + token.replace("'", "''") + "'"


def save(path, original, name, token):
    lines = original.splitlines(keepends=True)
    first, *others = entries(original)[name]
    for i in others:
        lines[i] = ""
    old = lines[first]
    indent = old[:len(old) - len(old.lstrip())]
    ending = old[len(old.rstrip("\r\n")):]
    lines[first] = indent + token_line(token) + ending
    updated = "".join(lines)
    if entries(updated)[name] != [first]:
        sys.exit("Cannot safely edit this YAML layout.")
    output = tempfile.NamedTemporaryFile(dir=path.parent, prefix=".secrets-", suffix=".tmp",
                                         delete=False)
    tmp = Path(output.name)
    try:
        with output:
            output.write(updated.encode("utf-8"))
        if path.is_symlink() or path.read_bytes() != original.encode("utf-8"):
            sys.exit("secrets.yaml changed during login. No changes saved.")
        tmp.replace(path)
    finally:
        tmp.unlink(missing_ok=True)


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    options = parser.add_mutually_exclusive_group()
    options.add_argument("--secret", help="Select a Secret by metadata.name instead of the menu")
    options.add_argument("--show", action="store_true",
                         help="Print a sensitive authToken line to this terminal without editing YAML")
    args = parser.parse_args()
    if not (sys.stdin.isatty() and sys.stdout.isatty() and sys.stderr.isatty()):
        sys.exit("Use a private interactive terminal without redirection.")
    if args.show:
        print("The token will be visible in terminal history. Keep it private.")
        print(token_line(login()))
        return
    if not SECRETS.is_file() or SECRETS.is_symlink():
        sys.exit("Prepare secrets.yaml from secrets.example.yaml first.")
    if subprocess.run(["git", "check-ignore", "-q", "secrets.yaml"], cwd=deploy.ROOT).returncode:
        sys.exit("Refusing to write credentials unless Git ignores secrets.yaml.")
    original = SECRETS.read_bytes().decode("utf-8")
    names = list(entries(original))
    name = args.secret
    if not name:
        for index, item in enumerate(names, start=1):
            print(f"{index}. {item}")
        selection = input("Which Secret should receive the new session? ").strip()
        if selection not in {str(n) for n in range(1, len(names) + 1)}:
            sys.exit("Invalid selection.")
        name = names[int(selection) - 1]
    if name not in names:
        sys.exit("No such Secret in secrets.yaml.")
    print(f"After login, replace the email, password, MFA or prior token for {name} with authToken.")
    if input("Continue? [y/N] ").lower().strip() not in ("y", "yes"):
        return
    save(SECRETS, original, name, login())
    print(f"Updated {name} in secrets.yaml. Kubernetes is unchanged.")


if __name__ == "__main__":
    try:
        main()
    except (EOFError, KeyboardInterrupt):
        sys.exit("Login cancelled.")
    except (OSError, UnicodeError, subprocess.CalledProcessError):
        sys.exit("Could not complete login or save the session. Check Docker Desktop and file access.")
