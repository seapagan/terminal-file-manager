# Run inside the owned ConPTY so we can read its actual console buffer.
$ErrorActionPreference = 'Stop'
# Keep the probe's VT commands even though the app inherits NO_COLOR.
$PSStyle.OutputRendering = 'Ansi'
$program, $arguments = $args
$console = $Host.UI.RawUI
$witness = 'TFM-MAIN-BUFFER-WITNESS'
# Keep the witness below the app's final disconnect message on the primary screen.
$witnessRow = 5
$region = [Management.Automation.Host.Rectangle]::new(0, $witnessRow, $witness.Length - 1, $witnessRow)

function Get-ConsoleWitness {
    $cells = $console.GetBufferContents($region)
    return -join $cells.Character
}

$position = $console.CursorPosition
[Console]::SetCursorPosition(0, $witnessRow)
$Host.UI.Write($witness)
$console.CursorPosition = $position
if ((Get-ConsoleWitness) -cne $witness) { throw 'Could not seed the primary console buffer.' }

# Check the witness detects an unrestored alternate screen independently of TFM.
$Host.UI.Write("`e[?1049h")
try {
    $Host.UI.Write('Independent alternate-screen probe')
    if ((Get-ConsoleWitness) -ceq $witness) { throw 'Console read-back did not follow the alternate screen.' }
}
finally { $Host.UI.Write("`e[?1049l") }
if ((Get-ConsoleWitness) -cne $witness) { throw 'The independent probe did not restore the primary console buffer.' }

& $program @arguments
if ($LASTEXITCODE -ne 0) { exit $LASTEXITCODE }
if ((Get-ConsoleWitness) -cne $witness) { throw 'TFM did not restore the primary console buffer.' }
Write-Output 'TFM-CONSOLE-RESTORATION-PASSED'
