#!/usr/bin/env sh
set -u

root=${CLAUDE_PROJECT_DIR:-$(CDPATH= cd -- "$(dirname -- "$0")/../.." && pwd)}

file=$(perl -MJSON::PP -e '
    local $/;
    my $input = decode_json(<STDIN>);
    print $input->{tool_input}{file_path} // "";
')

case "$file" in
    "$root"/vendor/*) exit 0 ;;
    *.rs) rust-formatter --quiet "$file" >/dev/null 2>&1 ;;
    *.wgsl | *.toml) ;;
    *) exit 0 ;;
esac

report=$(cd "$root" && cargo xtask comments "$file" 2>/dev/null)
status=$?

case "$status" in
    0) ;;
    1)
        printf 'Comments are banned in this project (see .claude/rules/style.md). Move what they say into names, types or docs:\n%s\n' "$report" >&2
        exit 2
        ;;
    *)
        printf 'cargo xtask comments could not scan %s (exit %s); run it by hand to see why\n' "$file" "$status" >&2
        exit 1
        ;;
esac
