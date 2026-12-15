{lib}: let
  tokensFor = expression:
    lib.filter (token: token != "")
    (lib.splitString " "
      (builtins.replaceStrings
        ["\n" "\r" "\t" "(" ")" "/"]
        [" " " " " " " ( " " ) " " OR "]
        expression));

  validIdentifier = value:
    !(builtins.elem value ["AND" "OR" "WITH"])
    && builtins.match "[A-Za-z0-9][A-Za-z0-9.-]*(:[A-Za-z0-9][A-Za-z0-9.-]*)?" value != null;

  # Configuration validation needs only the syntactic category. No dependency
  # expressions or policy verdicts are evaluated here.
  parse = expression: let
    primary = tokens:
      if tokens == []
      then null
      else let
        token = builtins.head tokens;
        rest = builtins.tail tokens;
      in
        if token == "("
        then let
          nested = chain (term rest);
        in
          if nested == null || nested.rest == [] || builtins.head nested.rest != ")"
          then null
          else nested // {rest = builtins.tail nested.rest;}
        else if validIdentifier token
        then {
          kind = "id";
          inherit rest;
        }
        else null;

    term = tokens: let
      left = primary tokens;
    in
      if left == null || left.rest == [] || builtins.head left.rest != "WITH"
      then left
      else let
        rest = builtins.tail left.rest;
      in
        if left.kind != "id" || rest == [] || !(validIdentifier (builtins.head rest))
        then null
        else {
          kind = "pair";
          rest = builtins.tail rest;
        };

    chain = left:
      if left == null || left.rest == [] || !(builtins.elem (builtins.head left.rest) ["AND" "OR"])
      then left
      else let
        right = term (builtins.tail left.rest);
      in
        if right == null
        then null
        else chain (right // {kind = "compound";});

    result = chain (term (tokensFor expression));
  in
    if result == null || result.rest != []
    then null
    else result.kind;
in {
  validEntry = expression: builtins.elem (parse expression) ["id" "pair"];
  validExpression = expression: parse expression != null;
}
