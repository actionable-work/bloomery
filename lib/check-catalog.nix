# Check catalog records read by `bloomery check`.
#
# Each record is a derivation that is never built. Its JSON lives in one
# environment attribute, so `nix derivation show .#<record>` reads it.
# Strict and permissive clients use distinct installable names for caching.
{lib}: let
  legacyAttribute = "bloomery:check";
  formatCheckAttribute = "core:treefmt-check";

  # A plain store reference keeps the recorded `.drv` file alive exactly as
  # long as the record, without depending on the derivation's outputs.
  derivationReference = drvPath: builtins.unsafeDiscardOutputDependency drvPath;

  evaluatedDerivation = value: let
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
  in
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
                then derivationReference path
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
        drvPath = derivationReference attempt.value;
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

  record = {
    name,
    system,
    field,
    value,
  }:
    derivation {
      inherit name system;
      # Records are read, never realized.
      builder = "/bin/false";
      ${field} = let
        json = builtins.toJSON value;
      in
        if field == "plan"
        then builtins.traceVerbose "bloomery-plan-begin" (builtins.seq json (builtins.traceVerbose "bloomery-plan-end" json))
        else json;
    };
in {
  catalog = {
    system,
    checks,
    formatter,
    healthSources,
    doctests ? {},
    projectChecks,
    baseline,
  }:
    record {
      name = "bloomery-catalog";
      inherit system;
      field = "catalog";
      value = {
        checks = builtins.attrNames (builtins.removeAttrs checks [legacyAttribute]);
        legacy = checks ? ${legacyAttribute};
        formatCheck =
          if checks ? ${formatCheckAttribute}
          then evaluatedDerivation checks.${formatCheckAttribute}
          else null;
        formatter =
          if formatter == null
          then null
          else {
            drvPath = derivationReference formatter.drvPath;
            program = builtins.unsafeDiscardStringContext (lib.getExe formatter);
          };
        inherit healthSources projectChecks;
        evaluationBaseline = true;
      };
    }
    // {
      # Keep these lazy and out of the serialized catalog.
      inherit doctests;
      evaluation = {inherit baseline checks;};
    };

  plan = {
    system,
    checks,
  }:
    record {
      name = "bloomery-plan";
      inherit system;
      field = "plan";
      value = {
        legacy = checks ? ${legacyAttribute};
        plan =
          builtins.mapAttrs (name: value: let
            result = evaluatedDerivation value;
            entry = builtins.addErrorContext "Bloomery check ${builtins.toJSON name}" (builtins.deepSeq result result);
          in
            builtins.traceVerbose ("bloomery-plan " + builtins.toJSON {inherit name entry;}) entry)
          (builtins.removeAttrs checks [legacyAttribute formatCheckAttribute]);
      };
    };
}
