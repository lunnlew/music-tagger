# Deterministic guard for scripts/ctest.ps1 run isolation (#353).
#
# Why: ctest.ps1 used to delete <proj>\target\tmp-test on the host before
# starting the container. Test fixtures are written relative to the test
# process working directory - crates/<crate>/target/tmp-test for unit tests
# (cargo sets cwd to the package root) plus the workspace-level target/tmp-test
# used by one mt-server test. The same checkout is bind-mounted into every
# container, so a concurrent run could have its fixture tree pulled out from
# under it. The fix gives every run its own fixture root on the host and bind
# mounts it at the paths the fixtures already use; nothing shared is deleted.
#
# What this guard asserts:
#   1. Static: every delete command in ctest.ps1 targets only $runRoot and
#      never a shared tmp-test path; the delete argument is resolved on the AST,
#      so only the exact $runRoot variable is accepted - a computed path
#      (Join-Path $runRoot '..', Split-Path $runRoot, $runRoot.Parent,
#      (Get-Item $runRoot).Parent) or any unresolvable expression fails;
#      a multi-target argument (array literal) fails as well;
#      the run id is pid + guid (unique per run); the project root defaults to
#      the script location, with -Proj override.
#   1b. Static: $runRoot itself is pinned down - it is bound exactly once, at
#      the top level of the script, to Join-Path <project> 'ctest-tmp' $runId.
#      A conditional rebind (`if ($Crates.Count -gt 1) { $runRoot = Split-Path
#      $runRoot -Parent }`) keeps every delete argument literally `$runRoot`,
#      so the argument-shape layer alone cannot see it. Scoped spellings of the
#      same name ($script:runRoot / $global:runRoot) count as the same binding.
#   1c. Self-test: the delete-target resolver is itself under test, so a wrong
#      AST type name cannot silently turn a branch into dead code again (it
#      used to abort the whole guard with an uncaught TypeNotFound).
#   2. Behavioural, without Docker: a docker.cmd shim on PATH records the
#      arguments of every `docker run`. We check that a run
#        - does NOT delete pre-existing fixture trees (sentinels survive),
#        - does NOT delete target/ctest-tmp itself (ancestor sentinel survives),
#        - mounts a fresh, existing per-run root at /app/target/tmp-test and at
#          /app/crates/<crate>/target/tmp-test for every crate,
#        - removes only its own run root afterwards,
#        - uses a different run root on a second run,
#        - derives the checkout from the script location when -Proj is omitted.
#
# Usage: powershell -NoProfile -File scripts/ctest-isolation.test.ps1
# Exit:  0 = pass, 1 = fail. No sleeps, no timing assumptions, no Docker needed.

$ErrorActionPreference = 'Stop'

$repoRoot = Split-Path $PSScriptRoot -Parent
$ctest = Join-Path $PSScriptRoot 'ctest.ps1'
$failures = New-Object 'System.Collections.Generic.List[string]'

function Assert-That {
  param([bool]$Condition, [string]$Message)
  if ($Condition) {
    Write-Host "ok   - $Message"
  } else {
    $failures.Add($Message)
    Write-Host "FAIL - $Message"
  }
}

# R368-01: the array-literal AST type is resolved BY NAME on purpose. A
# [System.Management.Automation.Language.ArrayLiteralAst] literal would break
# the whole script at load time when the name is wrong - no FAIL line at all -
# and the wrong name (ArrayLiteralExpressionAst) is exactly what used to make
# the "multiple targets" branch dead code: an array delete target aborted the
# guard with an uncaught TypeNotFound instead of producing a FAIL line.
$arrayLiteralAstType = 'System.Management.Automation.Language.ArrayLiteralAst' -as [type]

# Resolve one delete argument to a shape. Only the exact per-run root variable
# is accepted. A computed path that climbs one level (Join-Path $runRoot '..',
# Split-Path $runRoot, $runRoot.Parent, (Get-Item $runRoot).Parent) is reported
# as 'ancestor-expression'; anything else that cannot be proven to be $runRoot
# is 'unknown-expression'. Both are rejected: deleting the parent removes
# target/ctest-tmp, i.e. the fixture roots of every concurrent run.
function Get-DeleteTargetShape {
  param($Target)
  if ($null -eq $Target) { return 'missing' }
  if ($Target -is [System.Management.Automation.Language.VariableExpressionAst]) {
    if ($Target.VariablePath.UserPath -ieq 'runRoot') { return 'run-root' }
    return 'other-variable'
  }
  if ($Target -is [System.Management.Automation.Language.MemberExpressionAst]) {
    $memberName = $null
    if ($Target.Member -is [System.Management.Automation.Language.StringConstantExpressionAst]) { $memberName = $Target.Member.Value }
    if ($Target.Member -is [System.Management.Automation.Language.ExpandableStringExpressionAst]) { $memberName = $Target.Member.Value }
    if ($memberName -ieq 'Parent' -or $memberName -ieq 'Directory' -or $memberName -ieq 'Root') { return 'ancestor-expression' }
    return 'member-expression'
  }
  if ($Target -is [System.Management.Automation.Language.ParenExpressionAst]) {
    $innerCommands = @($Target.Pipeline.FindAll({
      param($node) $node -is [System.Management.Automation.Language.CommandAst]
    }, $true))
    if ($innerCommands.Count -eq 1) {
      $innerName = $innerCommands[0].GetCommandName()
      if ($innerName -and (@('join-path', 'split-path', 'get-item', 'resolve-path', 'convert-path') -contains $innerName.ToLowerInvariant())) {
        return 'ancestor-expression'
      }
    }
    return 'subexpression'
  }
  if ($Target -is [System.Management.Automation.Language.StringConstantExpressionAst]) { return 'string-literal' }
  if ($Target -is [System.Management.Automation.Language.ExpandableStringExpressionAst]) { return 'string-literal' }
  if ($null -ne $arrayLiteralAstType -and $Target -is $arrayLiteralAstType) { return 'multiple-targets' }
  return 'unknown-expression'
}

# Walk one delete command's AST and return its path arguments plus the path
# parameter names used. Remove-Item's path is -LiteralPath / -Path or the first
# positional argument; values of non-path parameters (e.g. -ErrorAction
# SilentlyContinue) are consumed so they are not mistaken for targets.
function Get-DeleteCommandTargets {
  param($Command)
  $pathParams = @('literalpath', 'path', 'lp', 'lpath', 'pspath')
  $valueParams = @(
    'erroraction', 'ea', 'errorvariable', 'ev', 'outbuffer', 'ob', 'outvariable', 'ov',
    'warningaction', 'wa', 'warningvariable', 'wv', 'informationaction', 'infa',
    'informationvariable', 'iv', 'pipelinevariable', 'pv', 'progressaction', 'progaction',
    'credential', 'stream', 'include', 'exclude', 'filter')
  $elements = @($Command.CommandElements)
  $positional = New-Object 'System.Collections.Generic.List[object]'
  $pathTargets = New-Object 'System.Collections.Generic.List[object]'
  $pathParameterNames = New-Object 'System.Collections.Generic.List[string]'
  for ($i = 1; $i -lt $elements.Count; $i++) {
    $element = $elements[$i]
    if ($element -is [System.Management.Automation.Language.CommandParameterAst]) {
      $parameterName = $element.ParameterName.ToLowerInvariant()
      if ($pathParams -contains $parameterName) {
        $pathParameterNames.Add($parameterName)
        if ($null -ne $element.Argument) {
          $pathTargets.Add($element.Argument)
        } elseif ($i + 1 -lt $elements.Count) {
          $i++
          $pathTargets.Add($elements[$i])
        } else {
          $pathTargets.Add($null)
        }
      } elseif (($valueParams -contains $parameterName) -and ($null -eq $element.Argument) -and ($i + 1 -lt $elements.Count)) {
        $i++
      }
    } else {
      $positional.Add($element)
    }
  }
  return [pscustomobject]@{
    Targets = ($pathTargets.ToArray() + $positional.ToArray())
    ParameterNames = $pathParameterNames.ToArray()
  }
}

# R368-02: $runRoot 的绑定检查。
#
# 静态层只校验"删除实参怎么写"，不校验"$runRoot 是从哪来的"：只要删除实参
# 字面等于 $runRoot 就算过。条件化的改绑（if ($Crates.Count -gt 1) {
# $runRoot = Split-Path $runRoot -Parent }）让实参仍然是 $runRoot，能绕过实参
# 形状这一层。这里补两条：绑定只发生一次，且必须是脚本顶层的
# Join-Path <project> 'ctest-tmp' $runId 形态。

# 赋值语句所处的位置：'top-level' 表示脚本顶层；'conditional' 表示落在
# if/循环体里；'function-body'/'nested-block' 表示根本不是脚本级绑定。
function Get-BindingScopeKind {
  param($Node)
  $chain = @()
  $parent = $Node.Parent
  while ($null -ne $parent) {
    $chain += $parent.GetType().Name
    $parent = $parent.Parent
  }
  $conditionalOwners = @(
    'IfStatementAst', 'WhileStatementAst', 'DoWhileStatementAst', 'DoUntilStatementAst',
    'ForStatementAst', 'ForEachStatementAst', 'SwitchStatementAst', 'TrapStatementAst')
  foreach ($owner in $conditionalOwners) {
    if ($chain -contains $owner) { return 'conditional' }
  }
  if ($chain -contains 'FunctionDefinitionAst') { return 'function-body' }
  if ($chain -contains 'StatementBlockAst') { return 'nested-block' }
  return 'top-level'
}

# 找出对 $runRoot 的所有赋值语句。
#
# 比对前必须先剥掉作用域前缀（-replace '^[^:]+:', ''）：脚本作用域里的 $runRoot
# 与 $script:runRoot 指的是同一个变量，只认裸名会让
# `if (...) { $script:runRoot = Split-Path $script:runRoot -Parent }`
# 这类同形改绑完全躲开绑定检查——R368-02 的洞会被一个作用域前缀重开（R383-01）。
# 同一个剥法把 $global:runRoot / $local:runRoot 也一起收进来：它们与 $runRoot
# 并非同一个变量，但把它们算作"又一次绑定"只会让守卫更严，不会更松。
function Get-RunRootAssignments {
  param($RootAst)
  return @($RootAst.FindAll({
    param($node)
    $node -is [System.Management.Automation.Language.AssignmentStatementAst] -and
      $null -ne $node.Left -and
      $node.Left -is [System.Management.Automation.Language.VariableExpressionAst] -and
      (($node.Left.VariablePath.UserPath -replace '^[^:]+:', '') -ieq 'runRoot')
  }, $true))
}

# 单次 $runRoot 绑定的右值形态：必须是 Join-Path <project> 'ctest-tmp' $runId。
#
# 已知取舍（R383-02）：本判据只认下面这一种写法，语义等价但写法不同的合法形态
# 会被误红——守卫是安全门，宁可误伤：
#   x Join-Path $proj (Join-Path 'target' (Join-Path 'ctest-tmp' $runId))
#       末位实参不是 $runId 变量            => shape: run-id-not-last
#   x Join-Path (Join-Path (Join-Path $proj 'target') 'ctest-tmp') "$runId"
#       末位实参是字符串而不是变量            => shape: run-id-not-last
# 要放行这些写法需要上层裁决（与 #374 中 (Join-Path $runRoot 'workspace') 的误红
# 面同性质），本轮只登记误伤面，不放宽判定。
function Get-RunRootBindingShape {
  param($Node)
  $rhs = $Node.Right
  if (-not ($rhs -is [System.Management.Automation.Language.PipelineAst])) { return 'not-a-pipeline' }
  $pipelineElements = @($rhs.PipelineElements)
  if ($pipelineElements.Count -ne 1) { return 'not-a-single-command' }
  $command = $pipelineElements[0]
  if (-not ($command -is [System.Management.Automation.Language.CommandAst])) { return 'not-a-command' }
  $commandName = $command.GetCommandName()
  if (-not $commandName -or $commandName.ToLowerInvariant() -ne 'join-path') { return 'not-a-join-path' }
  $commandElements = @($command.CommandElements)
  $lastElement = $commandElements[$commandElements.Count - 1]
  if (-not ($lastElement -is [System.Management.Automation.Language.VariableExpressionAst])) { return 'run-id-not-last' }
  if ($lastElement.VariablePath.UserPath -ine 'runId') { return 'run-id-not-last' }
  $strings = @($rhs.FindAll({
    param($node) $node -is [System.Management.Automation.Language.StringConstantExpressionAst]
  }, $true))
  $hasCtestTmp = $false
  foreach ($string in $strings) {
    if ($string.Value -like '*ctest-tmp*') { $hasCtestTmp = $true }
  }
  if (-not $hasCtestTmp) { return 'no-ctest-tmp-segment' }
  $variables = @($rhs.FindAll({
    param($node) $node -is [System.Management.Automation.Language.VariableExpressionAst]
  }, $true))
  $usesProjectRoot = $false
  foreach ($variable in $variables) {
    if ($variable.VariablePath.UserPath -ieq 'proj') { $usesProjectRoot = $true }
  }
  if (-not $usesProjectRoot) { return 'project-root-not-referenced' }
  return 'per-run-root'
}

# 自测用：把一段片段按静态层同一套判据过一遍，返回静态层会不会拒绝它。
# 'accepted' = 静态层放行；'rejected:<原因>' = 静态层会打出 FAIL 行。
function Get-BindingVerdict {
  param([string]$Snippet)
  $verdictTokens = $null
  $verdictErrors = $null
  $verdictAst = [System.Management.Automation.Language.Parser]::ParseInput($Snippet, [ref]$verdictTokens, [ref]$verdictErrors)
  if ($verdictErrors.Count -gt 0) { return 'probe-parse-error' }
  $verdictAssignments = Get-RunRootAssignments -RootAst $verdictAst
  if ($verdictAssignments.Count -ne 1) { return "rejected:assignment-count-$($verdictAssignments.Count)" }
  $verdictScope = Get-BindingScopeKind -Node $verdictAssignments[0]
  if ($verdictScope -ne 'top-level') { return "rejected:scope-$verdictScope" }
  $verdictShape = Get-RunRootBindingShape -Node $verdictAssignments[0]
  if ($verdictShape -ne 'per-run-root') { return "rejected:shape-$verdictShape" }
  return 'accepted'
}

# 解析器自测：用与静态层同一套判据给一行删除命令定形。
# R368-01 的教训是"注释声称能判的形态，判据其实永远判不到"，所以解析器本身
# 必须在测试范围内：一个写错的 AST 类型名只会让整条判据变成死代码。
function Get-ProbeDeleteShape {
  param([string]$Snippet)
  $probeTokens = $null
  $probeErrors = $null
  $probeAst = [System.Management.Automation.Language.Parser]::ParseInput($Snippet, [ref]$probeTokens, [ref]$probeErrors)
  if ($probeErrors.Count -gt 0) { return 'probe-parse-error' }
  $probeCommands = @($probeAst.FindAll({
    param($node)
    $node -is [System.Management.Automation.Language.CommandAst] -and $node.GetCommandName() -eq 'Remove-Item'
  }, $true))
  if ($probeCommands.Count -ne 1) { return 'probe-no-command' }
  try {
    $probeAnalysis = Get-DeleteCommandTargets -Command $probeCommands[0]
    $probeTargets = @($probeAnalysis.Targets)
    if ($probeTargets.Count -ne 1) { return "probe-target-count-$($probeTargets.Count)" }
    return Get-DeleteTargetShape $probeTargets[0]
  } catch {
    return 'probe-resolver-error'
  }
}

# target/ctest-tmp holds every per-run root. A delete that climbs one level
# removes it together with all concurrent runs' roots, which the per-run
# sentinels cannot see, so assert the ancestor directory and its sentinel too.
function Assert-AncestorRootsSurvived {
  param([string]$Stage)
  foreach ($dir in @($fakeAncestorDir, $realAncestorDir)) {
    Assert-That (Test-Path -LiteralPath $dir -PathType Container) "ancestor fixture root still exists after ${Stage}: $dir"
  }
  $missing = @($ancestorSentinels | Where-Object { -not (Test-Path -LiteralPath $_) })
  Assert-That ($missing.Count -eq 0) "ancestor fixture root target/ctest-tmp was not deleted (sentinel gone after ${Stage}): $($missing -join ', ')"
}

function Get-ShimLogLines {
  param([string]$LogPath)
  if (-not (Test-Path -LiteralPath $LogPath)) { return @() }
  return @(Get-Content -LiteralPath $LogPath -Encoding ASCII)
}

function Get-MountRecords {
  param([string]$LogPath)
  $records = @()
  foreach ($line in (Get-ShimLogLines $LogPath)) {
    if (-not $line.StartsWith('MOUNT=')) { continue }
    $parts = $line.Substring(6).Split('|')
    if ($parts.Count -ne 3) { continue }
    $records += [pscustomobject]@{
      Exists = ($parts[0] -eq 'True')
      Source = $parts[1]
      Target = $parts[2]
    }
  }
  return $records
}

function Invoke-ShimmedCtest {
  param([string[]]$CtestArgs, [string]$LogPath)
  if (Test-Path -LiteralPath $LogPath) {
    Remove-Item -LiteralPath $LogPath -Force
  }
  $env:CTEST_SHIM_LOG = $LogPath
  $savedPath = $env:PATH
  $env:PATH = $shimDir + ';' + $savedPath
  try {
    & powershell -NoProfile -ExecutionPolicy Bypass -File $ctest @CtestArgs
    if ($null -eq $LASTEXITCODE) { return -1 }
    return [int]$LASTEXITCODE
  } finally {
    $env:PATH = $savedPath
  }
}

# ---------------------------------------------------------------------------
# Static checks: the contract the script must express.
# ---------------------------------------------------------------------------
Assert-That (Test-Path -LiteralPath $ctest) "scripts/ctest.ps1 exists"
$text = Get-Content -LiteralPath $ctest -Raw

$tokens = $null
$parseErrors = $null
$ast = [System.Management.Automation.Language.Parser]::ParseFile($ctest, [ref]$tokens, [ref]$parseErrors)
Assert-That ($parseErrors.Count -eq 0) "ctest.ps1 parses without syntax errors ($($parseErrors.Count) errors)"

# Any delete command (and its aliases) must be scoped to the per-run root.
$deleteNames = @('Remove-Item', 'ri', 'rm', 'del', 'erase', 'rd', 'rmdir')
$deleteCommands = @($ast.FindAll({
  param($node)
  $node -is [System.Management.Automation.Language.CommandAst] -and
    ($deleteNames -contains $node.GetCommandName())
}, $true))
Assert-That ($deleteCommands.Count -ge 1) "ctest.ps1 cleans up its own per-run root with a delete command"
foreach ($node in $deleteCommands) {
  $extent = $node.Extent.Text
  Assert-That ($extent -notmatch 'tmp-test') "delete command never touches a shared tmp-test path: $extent"
  Assert-That ($extent -match '\$runRoot') "delete command only targets the per-run root: $extent"

  # Structural constraint: exactly one path argument, and it must be the exact
  # $runRoot variable. Text matching above cannot see (Join-Path $runRoot '..');
  # resolving the argument on the AST can, and anything unresolvable is a
  # failure too (this guard is a safety gate: false positives are acceptable).
  # A safety gate must never end on an uncaught exception: every error while
  # resolving the delete target becomes an ordinary FAIL line instead.
  $analysis = $null
  $targets = @()
  $analysisError = $null
  try {
    $analysis = Get-DeleteCommandTargets -Command $node
    $targets = @($analysis.Targets)
  } catch {
    $analysisError = $_.Exception.Message
  }
  Assert-That ($null -eq $analysisError) "delete command could be analysed on the AST (error: $analysisError): $extent"
  Assert-That ($targets.Count -eq 1) "delete command takes exactly one path target: $extent"
  foreach ($target in $targets) {
    $targetText = if ($null -ne $target) { $target.Extent.Text } else { '<missing>' }
    $shape = 'resolver-error'
    try {
      $shape = Get-DeleteTargetShape $target
    } catch {
      $shape = 'resolver-error'
      $targetText = "$targetText (resolver error: $($_.Exception.Message))"
    }
    Assert-That ($shape -eq 'run-root') "delete target must be exactly the per-run root; computed or unknown paths are rejected (shape: $shape, target: $targetText): $extent"
  }
  Assert-That (@($analysis.ParameterNames) -notcontains 'path') "delete command must use -LiteralPath, not wildcard -Path: $extent"
}

# --- R368-02: the binding of $runRoot ---------------------------------------
# The argument-shape layer above only looks at how the delete argument is
# spelled. It must also pin down where the per-run root comes from: $runRoot
# has to be bound exactly once, at the top level of the script, to the per-run
# path. Otherwise a rebind (`if ($Crates.Count -gt 1) { $runRoot = Split-Path
# $runRoot -Parent }`) keeps every delete argument literally `$runRoot` and
# slips past the whole static layer.
$runRootAssignments = Get-RunRootAssignments -RootAst $ast
Assert-That ($runRootAssignments.Count -eq 1) "runRoot is bound exactly once (found $($runRootAssignments.Count) assignment(s) to `$runRoot)"
if ($runRootAssignments.Count -eq 1) {
  $runRootBinding = $runRootAssignments[0]
  $bindingScope = Get-BindingScopeKind -Node $runRootBinding
  Assert-That ($bindingScope -eq 'top-level') "runRoot is bound at the top level, not inside a conditional/loop/function body (scope: $bindingScope): $($runRootBinding.Extent.Text)"
  $bindingShape = Get-RunRootBindingShape -Node $runRootBinding
  Assert-That ($bindingShape -eq 'per-run-root') "runRoot is bound to Join-Path <project> 'ctest-tmp' `$runId (shape: $bindingShape): $($runRootBinding.Extent.Text)"
}

# --- R383-01: 带作用域前缀的同形改绑也必须被挡住 -----------------------------
# $script:runRoot / $global:runRoot 是 $runRoot 的同形写法；只认裸名会让
# `if (...) { $script:runRoot = Split-Path $script:runRoot -Parent }` 整条保持绿，
# R368-02 的洞被一个作用域前缀重开。下面用与静态层同一套判据把两种形态各跑一遍。
$probeScopedRebind = Get-BindingVerdict "if (`$Crates.Count -gt 1) { `$script:runRoot = Split-Path `$script:runRoot -Parent }"
Assert-That ($probeScopedRebind -like 'rejected:*') "a conditional `$script:runRoot rebind is rejected by the static layer (verdict: $probeScopedRebind)"
$probeGlobalRebind = Get-BindingVerdict "if (`$Crates.Count -gt 1) { `$global:runRoot = Split-Path `$global:runRoot -Parent }"
Assert-That ($probeGlobalRebind -like 'rejected:*') "a conditional `$global:runRoot rebind is rejected by the static layer (verdict: $probeGlobalRebind)"
$probeScopedRebindAfterBinding = Get-BindingVerdict "`$runRoot = Join-Path (Join-Path (Join-Path `$proj 'target') 'ctest-tmp') `$runId`r`nif (`$Crates.Count -gt 1) { `$script:runRoot = Split-Path `$script:runRoot -Parent }"
Assert-That ($probeScopedRebindAfterBinding -like 'rejected:*') "a `$script:runRoot rebind next to the canonical binding is rejected by the static layer (verdict: $probeScopedRebindAfterBinding)"
$probeCanonicalBinding = Get-BindingVerdict "`$runRoot = Join-Path (Join-Path (Join-Path `$proj 'target') 'ctest-tmp') `$runId"
Assert-That ($probeCanonicalBinding -eq 'accepted') "the canonical per-run binding is accepted by the static layer (verdict: $probeCanonicalBinding)"

# --- R368-01: the delete-target resolver is under test ----------------------
Assert-That ($null -ne $arrayLiteralAstType) "AST type ArrayLiteralAst resolves, so the multiple-targets branch is live"
$probeMultiTarget = Get-ProbeDeleteShape "Remove-Item -LiteralPath `$runRoot, (Join-Path `$runRoot '..') -Recurse -Force"
Assert-That ($probeMultiTarget -eq 'multiple-targets') "delete-target resolver classifies a multi-target argument as multiple-targets (got: $probeMultiTarget)"
Assert-That ($probeMultiTarget -ne 'run-root') "a multi-target delete argument is rejected by the static layer (a FAIL line, not a crash)"
$probeRunRoot = Get-ProbeDeleteShape "Remove-Item -LiteralPath `$runRoot -Recurse -Force"
Assert-That ($probeRunRoot -eq 'run-root') "delete-target resolver classifies the plain per-run root as run-root (got: $probeRunRoot)"
$probeAncestor = Get-ProbeDeleteShape "Remove-Item -LiteralPath (Join-Path `$runRoot '..') -Recurse -Force"
Assert-That ($probeAncestor -eq 'ancestor-expression') "delete-target resolver classifies a computed ancestor path as ancestor-expression (got: $probeAncestor)"

$runIdLine = [regex]::Match($text, '(?m)^\s*\$runId\s*=.*$')
Assert-That ($runIdLine.Success) "ctest.ps1 defines a per-run id"
if ($runIdLine.Success) {
  Assert-That ($runIdLine.Value -match '\$PID') "per-run id contains the process id"
  Assert-That ($runIdLine.Value -match 'NewGuid|Ticks|Stopwatch|UtcNow') "per-run id contains a uniqueness source (guid/clock)"
}

Assert-That ($text -match '\[string\]\$Proj') "ctest.ps1 accepts an optional -Proj override"
Assert-That ($text -match 'Split-Path\s+\$PSScriptRoot\s+-Parent') "default project root derives from the script location"
Assert-That ($text -match "=\s*'mt-target'") "default target volume stays mt-target (backward compatible)"

# Fail fast: never execute a script that does not even express the contract,
# so the guard itself cannot trigger the destructive behaviour it guards against.
if ($failures.Count -gt 0) {
  Write-Host ''
  Write-Host "FAILED (static contract): $($failures.Count) check(s)"
  foreach ($failure in $failures) { Write-Host " - $failure" }
  exit 1
}

# ---------------------------------------------------------------------------
# Behavioural checks with a docker shim (no Docker involved).
# ---------------------------------------------------------------------------
$selfTestRoot = Join-Path (Join-Path $repoRoot 'target') 'ctest-isolation-selftest'
$runDir = Join-Path $selfTestRoot ([guid]::NewGuid().ToString('N'))
$shimDir = Join-Path $runDir 'bin'
$fakeProj = Join-Path $runDir 'proj'
$log1 = Join-Path $runDir 'docker-run-1.log'
$log2 = Join-Path $runDir 'docker-run-2.log'
$log3 = Join-Path $runDir 'docker-run-3.log'

# Crates that really exist in this checkout: the fake project mirrors them so
# per-crate fixture roots are exercised for every crate the real project uses.
$crateNames = @()
$realCratesDir = Join-Path $repoRoot 'crates'
if (Test-Path -LiteralPath $realCratesDir) {
  $crateNames = @(Get-ChildItem -LiteralPath $realCratesDir -Directory |
    Where-Object { Test-Path -LiteralPath (Join-Path $_.FullName 'Cargo.toml') } |
    ForEach-Object { $_.Name })
}
if ($crateNames.Count -eq 0) { $crateNames = @('mt-db') }

$realSentinels = New-Object 'System.Collections.Generic.List[string]'
$fakeSentinels = New-Object 'System.Collections.Generic.List[string]'
$ancestorSentinels = New-Object 'System.Collections.Generic.List[string]'
$ancestorDirsCreated = New-Object 'System.Collections.Generic.List[string]'
$testPassed = $false

try {
  New-Item -ItemType Directory -Force -Path $shimDir | Out-Null
  New-Item -ItemType Directory -Force -Path (Join-Path $fakeProj 'target\tmp-test') | Out-Null
  Set-Content -LiteralPath (Join-Path $fakeProj 'Cargo.toml') -Value '' -Encoding ASCII
  $fakeRootSentinel = Join-Path $fakeProj 'target\tmp-test\sentinel.txt'
  Set-Content -LiteralPath $fakeRootSentinel -Value 'keep' -Encoding ASCII
  $fakeSentinels.Add($fakeRootSentinel)

  foreach ($name in $crateNames) {
    $crateDir = Join-Path (Join-Path $fakeProj 'crates') $name
    $fixtureDir = Join-Path (Join-Path $crateDir 'target') 'tmp-test'
    New-Item -ItemType Directory -Force -Path $fixtureDir | Out-Null
    Set-Content -LiteralPath (Join-Path $crateDir 'Cargo.toml') -Value '' -Encoding ASCII
    $sentinel = Join-Path $fixtureDir 'sentinel.txt'
    Set-Content -LiteralPath $sentinel -Value 'keep' -Encoding ASCII
    $fakeSentinels.Add($sentinel)
  }

  # docker.cmd -> docker-shim.ps1: records every argument and whether each
  # /app mount source existed when the container was launched.
  $shimPs1 = @'
$log = $env:CTEST_SHIM_LOG
if (-not $log) { exit 2 }
$out = @()
$out += 'INVOKED'
foreach ($a in $args) {
  $out += ('ARG=' + $a)
  $marker = $a.LastIndexOf(':/app/')
  if ($marker -gt 0) {
    $src = $a.Substring(0, $marker)
    $dst = $a.Substring($marker + 1)
    $exists = Test-Path -LiteralPath $src
    $out += ('MOUNT=' + $exists + '|' + $src + '|' + $dst)
  }
}
Add-Content -LiteralPath $log -Value $out -Encoding ASCII
exit 0
'@
  Set-Content -LiteralPath (Join-Path $shimDir 'docker-shim.ps1') -Value $shimPs1 -Encoding ASCII
  $dockerCmd = @'
@echo off
@powershell -NoProfile -ExecutionPolicy Bypass -File "%~dp0docker-shim.ps1" %*
exit /b %ERRORLEVEL%
'@
  Set-Content -LiteralPath (Join-Path $shimDir 'docker.cmd') -Value $dockerCmd -Encoding ASCII

  # Sentinels in the real checkout: proves an explicit run against this repo
  # (the default -Proj path) never deletes its fixture trees either.
  $realRootSentinel = Join-Path (Join-Path (Join-Path $repoRoot 'target') 'tmp-test') 'isolation-guard-sentinel.txt'
  New-Item -ItemType Directory -Force -Path (Split-Path $realRootSentinel -Parent) | Out-Null
  Set-Content -LiteralPath $realRootSentinel -Value 'keep' -Encoding ASCII
  $realSentinels.Add($realRootSentinel)
  foreach ($name in $crateNames) {
    $fixtureDir = Join-Path (Join-Path (Join-Path (Join-Path $repoRoot 'crates') $name) 'target') 'tmp-test'
    New-Item -ItemType Directory -Force -Path $fixtureDir | Out-Null
    $sentinel = Join-Path $fixtureDir 'isolation-guard-sentinel.txt'
    Set-Content -LiteralPath $sentinel -Value 'keep' -Encoding ASCII
    $realSentinels.Add($sentinel)
  }

  # Ancestor sentinel: the parent fixture root target/ctest-tmp must survive as
  # well. Every per-run root lives under it, so a delete that climbs one level
  # removes all of them at once while the per-run sentinels (all inside the run
  # roots) stay green - which is exactly the gap this sentinel closes.
  $fakeAncestorDir = Join-Path (Join-Path $fakeProj 'target') 'ctest-tmp'
  New-Item -ItemType Directory -Force -Path $fakeAncestorDir | Out-Null
  $fakeAncestorSentinel = Join-Path $fakeAncestorDir '.keep-guard'
  Set-Content -LiteralPath $fakeAncestorSentinel -Value 'keep' -Encoding ASCII
  $ancestorSentinels.Add($fakeAncestorSentinel)

  $realAncestorDir = Join-Path (Join-Path $repoRoot 'target') 'ctest-tmp'
  $realAncestorExisted = Test-Path -LiteralPath $realAncestorDir -PathType Container
  New-Item -ItemType Directory -Force -Path $realAncestorDir | Out-Null
  if (-not $realAncestorExisted) { $ancestorDirsCreated.Add($realAncestorDir) }
  $realAncestorSentinel = Join-Path $realAncestorDir '.keep-guard'
  Set-Content -LiteralPath $realAncestorSentinel -Value 'keep' -Encoding ASCII
  $ancestorSentinels.Add($realAncestorSentinel)

  # ---- Run 1: explicit -Proj, same checkout, one crate argument. ----
  $code1 = Invoke-ShimmedCtest -CtestArgs @('-Proj', $fakeProj, 'mt-db') -LogPath $log1
  Assert-That ($code1 -eq 0) "shimmed run with -Proj exits 0 (got $code1)"

  $lines1 = Get-ShimLogLines $log1
  Assert-That (@($lines1 | Where-Object { $_ -eq 'INVOKED' }).Count -eq 1) "docker was invoked exactly once"
  Assert-That (@($lines1 | Where-Object { $_ -eq ('ARG=' + $fakeProj + ':/app') }).Count -eq 1) "checkout is mounted at /app"

  $mounts1 = @(Get-MountRecords $log1)
  $expectedTargets = @('/app/target/tmp-test') + @($crateNames | ForEach-Object { "/app/crates/$_/target/tmp-test" })
  $actualTargets = @($mounts1 | ForEach-Object { $_.Target })
  $missingTargets = @($expectedTargets | Where-Object { $actualTargets -notcontains $_ })
  $extraTargets = @($actualTargets | Where-Object { $expectedTargets -notcontains $_ })
  Assert-That ($missingTargets.Count -eq 0 -and $extraTargets.Count -eq 0) "run mounts exactly one fixture root per crate plus the workspace root (missing: $($missingTargets -join ', '); unexpected: $($extraTargets -join ', '))"

  $fakePrefix = Join-Path $fakeProj 'target\ctest-tmp'
  $fakePrefix = $fakePrefix + '\'
  foreach ($mount in $mounts1) {
    Assert-That ($mount.Exists) "run root existed when docker started: $($mount.Source)"
    Assert-That ($mount.Source.StartsWith($fakePrefix, [System.StringComparison]::OrdinalIgnoreCase)) "run root lives under the checkout target/ctest-tmp: $($mount.Source)"
  }
  $sources1 = @($mounts1 | ForEach-Object { $_.Source })
  Assert-That ((@($sources1 | Sort-Object -Unique)).Count -eq $sources1.Count) "fixture roots are distinct within a run"

  $missingFake = @($fakeSentinels | Where-Object { -not (Test-Path -LiteralPath $_) })
  Assert-That ($missingFake.Count -eq 0) "run 1 did not delete pre-existing fixture trees (missing: $($missingFake -join ', '))"

  foreach ($source in $sources1) {
    Assert-That (-not (Test-Path -LiteralPath $source)) "run root removed after run 1: $source"
  }
  Assert-AncestorRootsSurvived -Stage 'run 1'

  # ---- Run 2: same checkout again; must use a different run root. ----
  $code2 = Invoke-ShimmedCtest -CtestArgs @('-Proj', $fakeProj, 'mt-db') -LogPath $log2
  Assert-That ($code2 -eq 0) "second shimmed run exits 0 (got $code2)"
  $mounts2 = @(Get-MountRecords $log2)
  $sources2 = @($mounts2 | ForEach-Object { $_.Source })
  $overlap = @($sources1 | Where-Object { $sources2 -contains $_ })
  Assert-That ($overlap.Count -eq 0) "two runs never share a fixture root"
  Assert-That ($sources2.Count -eq $expectedTargets.Count) "second run mounts the same set of container paths"
  $missingFake2 = @($fakeSentinels | Where-Object { -not (Test-Path -LiteralPath $_) })
  Assert-That ($missingFake2.Count -eq 0) "run 2 did not delete pre-existing fixture trees (missing: $($missingFake2 -join ', '))"
  foreach ($source in $sources2) {
    Assert-That (-not (Test-Path -LiteralPath $source)) "run root removed after run 2: $source"
  }
  Assert-AncestorRootsSurvived -Stage 'run 2'

  # ---- Run 3: no -Proj, invoked from an unrelated cwd -> script location. ----
  Push-Location $runDir
  try {
    $code3 = Invoke-ShimmedCtest -CtestArgs @('mt-db') -LogPath $log3
  } finally {
    Pop-Location
  }
  Assert-That ($code3 -eq 0) "shimmed run without -Proj exits 0 (got $code3)"
  $mounts3 = @(Get-MountRecords $log3)
  $repoPrefix = Join-Path $repoRoot 'target\ctest-tmp'
  $repoPrefix = $repoPrefix + '\'
  $sources3 = @($mounts3 | ForEach-Object { $_.Source })
  Assert-That ($sources3.Count -eq $expectedTargets.Count) "default run mounts a fixture root per crate plus the workspace root"
  foreach ($mount in $mounts3) {
    Assert-That ($mount.Source.StartsWith($repoPrefix, [System.StringComparison]::OrdinalIgnoreCase)) "default -Proj resolves to this checkout, not the caller cwd: $($mount.Source)"
    Assert-That ($mount.Exists) "default run root existed when docker started: $($mount.Source)"
  }
  $missingReal = @($realSentinels | Where-Object { -not (Test-Path -LiteralPath $_) })
  Assert-That ($missingReal.Count -eq 0) "default run did not delete this checkout's fixture trees (missing: $($missingReal -join ', '))"
  foreach ($source in $sources3) {
    Assert-That (-not (Test-Path -LiteralPath $source)) "run root removed after run 3: $source"
  }
  Assert-AncestorRootsSurvived -Stage 'run 3'

  $testPassed = $true
} finally {
  foreach ($sentinel in $realSentinels) {
    if (Test-Path -LiteralPath $sentinel) {
      Remove-Item -LiteralPath $sentinel -Force -ErrorAction SilentlyContinue
    }
  }
  foreach ($sentinel in $ancestorSentinels) {
    if (Test-Path -LiteralPath $sentinel) {
      Remove-Item -LiteralPath $sentinel -Force -ErrorAction SilentlyContinue
    }
  }
  foreach ($dir in $ancestorDirsCreated) {
    if (Test-Path -LiteralPath $dir -PathType Container) {
      $left = @(Get-ChildItem -LiteralPath $dir -Force -ErrorAction SilentlyContinue)
      if ($left.Count -eq 0) {
        Remove-Item -LiteralPath $dir -Force -ErrorAction SilentlyContinue
      }
    }
  }
  if (Test-Path -LiteralPath $runDir) {
    Remove-Item -LiteralPath $runDir -Recurse -Force -ErrorAction SilentlyContinue
  }
  if (Test-Path -LiteralPath $selfTestRoot) {
    $left = @(Get-ChildItem -LiteralPath $selfTestRoot -Force -ErrorAction SilentlyContinue)
    if ($left.Count -eq 0) {
      Remove-Item -LiteralPath $selfTestRoot -Force -ErrorAction SilentlyContinue
    }
  }
}

if ($failures.Count -gt 0) {
  Write-Host ''
  Write-Host "FAILED: $($failures.Count) check(s)"
  foreach ($failure in $failures) { Write-Host " - $failure" }
  exit 1
}
Write-Host ''
Write-Host 'PASS: ctest.ps1 run isolation guard'
exit 0
