#!/bin/sh
# Check that `wipe()` and `wiped_on_free` leave nothing of a key in the memory of the process.
# tests/wipe_memory/main.ferro explains the method. Usage: ci/wipe-memory.sh <ferro>
set -eu
cd "$(dirname "$0")/.."
ferro=$1
work=$(mktemp -d)
pid=
trap '[ -z "$pid" ] || kill "$pid" 2>/dev/null || true; rm -rf "$work"' EXIT
"$ferro" build tests/wipe_memory/main.ferro -o "$work/program" > /dev/null
if [ "$(uname)" = Darwin ]; then
    # macOS shows the memory of a process only if its program allows it.
    cat > "$work/allow.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict><key>com.apple.security.get-task-allow</key><true/></dict></plist>
PLIST
    codesign --force --sign - --entitlements "$work/allow.plist" "$work/program" 2> /dev/null
    save() { lldb --batch -p "$1" -o "process save-core --style modified-memory $work/image" && test -s "$work/image"; }
else
    command -v gcore >/dev/null || { sudo apt-get update -q && sudo apt-get install -y -q gdb; }
    # Many systems let only an administrator look at a process that is not a child.
    save() {
        gcore -a -o "$work/core" "$1" || sudo -n gcore -a -o "$work/core" "$1"
        [ -r "$work/core.$1" ] || sudo -n chown "$(id -u)" "$work/core.$1"
        mv "$work/core.$1" "$work/image"
    }
fi

# count <way>: how many parts of the key are still in memory
count() {
    "$work/program" "$1" seed > "$work/state" & pid=$!
    for _ in $(seq 100); do grep -q waiting "$work/state" && break; sleep 0.1; done
    grep -q waiting "$work/state" || { echo "$1: the program failed" >&2; exit 1; }
    rm -f "$work/image"
    save "$pid" > "$work/save.log" 2>&1 || { cat "$work/save.log" >&2; exit 1; }
    # lldb can end the process itself.
    kill "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    pid=
    "$work/program" search "$work/image" seed > "$work/found"
}

# The search must find a key that is in use, and one that was freed without a wipe.
for way in keep plain; do
    count "$way"
    [ "$(cat "$work/found")" != 0 ] || { echo "$way: the search misses the key" >&2; exit 1; }
    echo "$way: $(cat "$work/found") parts found, as expected"
done
bad=0
for way in ends returns fails asks clears copies joins grows wipes array; do
    count "$way"
    echo "$way: $(cat "$work/found") parts found"
    [ "$(cat "$work/found")" = 0 ] || bad=1
done
[ "$bad" = 0 ] || { echo "A wiped key stays in memory" >&2; exit 1; }
echo "No wiped key stays in memory"
