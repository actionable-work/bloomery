selected: checks: let
  legacy = builtins.hasAttr "bloomery:check" checks;
  # Only selected attributes are forced; a selected name that no longer exists
  # is omitted so the caller can report it.
  wanted = builtins.listToAttrs (map (name: {
      inherit name;
      value = null;
    })
    selected);
  filtered = builtins.intersectAttrs wanted (builtins.removeAttrs checks ["bloomery:check"]);
  plan =
    builtins.mapAttrs (name: value: let
      attempt = builtins.tryEval value.drvPath;
      ids = value.bloomery or value.passthru.bloomery or [];
      tests = value.bloomeryTests or [];
      own = value.bloomeryRunsIgnored or value.passthru.bloomeryRunsIgnored or [];
      composed = value.bloomeryRunsIgnoredFrom or value.passthru.bloomeryRunsIgnoredFrom or [];
      valid = xs: builtins.isList xs && builtins.all builtins.isString xs;
      metadata = builtins.tryEval (valid ids && valid tests);
      # Names the declaration that is not a list of strings.
      misdeclared = builtins.tryEval (
        if !(valid own)
        then "bloomeryRunsIgnored"
        else
          builtins.foldl' (found: entry:
            if found != "" || valid entry.crates
            then found
            else "bloomeryRunsIgnored of check ${entry.check}") ""
          composed
      );
      # [flake, crate, declaring check]. The root flake is "", and an empty
      # check means the planned one.
      ignored =
        map (crate: ["" crate ""]) own
        ++ builtins.concatMap (entry: map (crate: [entry.flake crate entry.check]) entry.crates) composed;
      entry = builtins.addErrorContext "Bloomery check ${builtins.toJSON name}" (builtins.deepSeq result result);
      result =
        if attempt.success && !(misdeclared.success && misdeclared.value == "")
        then {
          success = false;
          invalidEvidence =
            if misdeclared.success
            then misdeclared.value
            else true;
        }
        else if attempt.success && !(metadata.success && metadata.value)
        then {
          success = false;
          invalidEvidence = true;
        }
        else if attempt.success
        then
          (
            if value ? bloomeryCutoff
            then let
              inputs = value.bloomeryCutoff.inputs or null;
              paths =
                if builtins.isList inputs
                then
                  map (pkg: let
                    path = pkg.drvPath or null;
                  in
                    if builtins.isString path
                    then builtins.unsafeDiscardOutputDependency path
                    else null)
                  inputs
                else [];
              attemptPaths = builtins.tryEval (builtins.deepSeq paths paths);
            in {
              cutoff =
                if attemptPaths.success
                then attemptPaths.value
                else [];
            }
            else {}
          )
          // {
            success = true;
            drvPath = attempt.value;
          }
          // (
            if ids != []
            then {bloomery = ids;}
            else {}
          )
          // (
            if tests != []
            then {nestedTests = tests;}
            else {}
          )
          // (
            if ignored != []
            then {runsIgnored = ignored;}
            else {}
          )
        else {success = false;};
    in
      builtins.trace ("bloomery-selected " + builtins.toJSON {inherit name entry;}) entry)
    filtered;
in {inherit legacy plan;}
