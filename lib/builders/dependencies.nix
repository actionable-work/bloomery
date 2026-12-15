{
  lib,
  tools,
}: {
  dependencyBindings ? null,
  buildScriptBindings ? dependencyBindings,
}: let
  bindings = entries:
    lib.escapeShellArg (builtins.toJSON (map (entry: {
        path = toString entry.dependency;
        name = entry.externName;
      }) (
        if entries == null
        then []
        else entries
      )));
in ''
  resolve_deps() {
    local -n extern_flags="$1" link_flags="$2"
    local config record
    case "$1" in
      BUILD_SCRIPT*) config=${bindings buildScriptBindings} ;;
      *) config=${bindings dependencyBindings} ;;
    esac
    shift 2
    ${tools.artifacts}/bin/bloomery-artifacts stage "$config" "$@" > "$TMPDIR/staged-flags" || return 1
    while IFS= read -r -d "" record; do
      case "$record" in
        extern=*) extern_flags+=("--extern" "''${record#extern=}") ;;
        link=*) link_flags+=("''${record#link=}") ;;
      esac
    done < "$TMPDIR/staged-flags"
  }
''
