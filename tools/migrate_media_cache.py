"""Copy completed provider results and expiring daily counters between local releases."""
import argparse
import json
import re
import sys

import deploy

# Select in Redis. No comments, pending leases or other keys cross the source boundary.
SCAN = """
local page=redis.call('SCAN',ARGV[1],'MATCH','*obsidian:result:v1:*','COUNT',32)
local out={}
for _,k in ipairs(page[2]) do
    local prefix,digest=string.match(k,'^(.-)obsidian:result:v1:([a-f0-9]+)$')
    if digest and #digest==64 and (prefix=='' or prefix=='daily:' or prefix=='daily-units:') then
        local v=redis.call('GET',k)
        local exp=redis.call('PEXPIRETIME',k)
        if v and ((prefix=='' and string.sub(v,1,6)=='ready:') or
            (prefix~='' and exp>0 and string.match(v,'^%d+$'))) then
            table.insert(out,{k,v,exp})
        end
    end
end
return cjson.encode({page[1],out})
"""

COPY = """
local n=0
for _,entry in ipairs(cjson.decode(ARGV[1])) do
    local k,v,exp=unpack(entry)
    local ok
    if exp==-1 then
        ok=redis.call('SET',k,v,'NX')
    elseif exp>0 then
        ok=redis.call('SET',k,v,'NX','PXAT',exp)
    end
    if ok then n=n+1 end
end
return n
"""


REDIS_CLI = ("sh", "-ec", 'if [ -f /run/redis-auth/password ]; then '
             'export REDISCLI_AUTH="$(cat /run/redis-auth/password)"; fi; exec redis-cli "$@"', "sh")


def redis(release, socket, *args, data=None):
    return deploy.kubectl("exec", *(["-i"] if data else []), "deployment/" + release,
                          "-c", "redis", "--", *REDIS_CLI, "-s", socket, "--raw",
                          *args, payload=data, error="Cannot access the local cache.")


def migrate(apply=False, source=None, target="media-service"):
    if source is None:
        source = next((name for name in (deploy.REDIS, deploy.READER) if deploy.volumes_for(name)), deploy.LEGACY)
    cursor = "0"
    found = copied = 0
    while True:
        raw = redis(source, "/run/obsidian-cache/redis.sock", "EVAL", SCAN, "0", cursor)
        cursor, rows = json.loads(raw)
        if not cursor.isdecimal():
            raise ValueError
        for key, value, expiry in rows:
            if (not re.fullmatch(r"(?:daily(?:-units)?:)?obsidian:result:v1:[0-9a-f]{64}", key)
                    or not isinstance(expiry, int)
                    or not (value.isdecimal() if key.startswith("daily") else value.startswith("ready:"))):
                raise ValueError
        found += len(rows)
        if rows and apply:
            # No cache values in process arguments, diagnostics or terminal output.
            copied += int(redis(target, "/socket/redis.sock", "-x", "EVAL", COPY, "0",
                                data=json.dumps(rows).encode()))
        if cursor == "0":
            return found, copied


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--apply", action="store_true", help="Insert missing keys. Default is count only.")
    args = parser.parse_args()
    try:
        found, copied = migrate(args.apply)
    except (ValueError, TypeError, AttributeError):
        sys.exit("Invalid cache response. Check Redis and available storage.")
    print(f"Eligible entries scanned: {found}. Copied: {copied}. Source unchanged.")


if __name__ == "__main__":
    main()
