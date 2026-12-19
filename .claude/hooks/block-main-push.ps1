# Hook PreToolUse (Bash) : refuse un `git push` qui vise main (directement ou depuis la branche main).
# main est protégé côté GitHub (ruleset) ; ce hook évite d'essayer et rappelle de passer par une PR.
$in = [Console]::In.ReadToEnd() | ConvertFrom-Json
$cmd = [string]$in.tool_input.command
if ($cmd -notmatch '\bgit\b.*\bpush\b') { exit 0 }

$onMain = $false
if ($cmd -match '(\s|:|/)main(\s|$)') {
    $onMain = $true   # `git push origin main`, `HEAD:main`...
}
elseif ($cmd -match '^\s*git\s+push(\s+-\S+)*(\s+\S+)?\s*$') {
    # push « nu » (`git push`, `git push -u origin`) : vaut pour la branche courante
    if ((git rev-parse --abbrev-ref HEAD 2>$null) -eq 'main') { $onMain = $true }
}

if ($onMain) {
    [Console]::Error.WriteLine('Push vers main refusé : crée une branche et ouvre une PR (voir AGENTS.md). Les tags de release passent par scripts/release.ps1.')
    exit 2
}
exit 0
