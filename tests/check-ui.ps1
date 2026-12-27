$ErrorActionPreference = 'Stop'
$info = New-Object System.Diagnostics.ProcessStartInfo
$info.FileName = (Get-Command node.exe -CommandType Application | Select-Object -First 1).Source
$info.Arguments = '-'
$info.WorkingDirectory = Split-Path -Parent $PSScriptRoot
$info.UseShellExecute = $false
$info.CreateNoWindow = $true
$info.WindowStyle = 'Hidden'
$info.RedirectStandardInput = $true
$info.RedirectStandardError = $true
$info.RedirectStandardOutput = $true
$process = [System.Diagnostics.Process]::Start($info)
try {
    $errText = $process.StandardError.ReadToEndAsync()
    $outText = $process.StandardOutput.ReadToEndAsync()
    $process.StandardInput.WriteLine(@'
const fs = require('node:fs');
const vm = require('node:vm');
const { wrap } = require('node:module');
let count = 0;
for (const [dir, ext] of [['ui', '.js'], ['tests', '.cjs']]) {
  for (const name of fs.readdirSync(dir)) {
    if (!name.endsWith(ext)) continue;
    const filename = dir + '/' + name;
    const text = fs.readFileSync(filename, 'utf8');
    new vm.Script(ext === '.cjs' ? wrap(text) : text, { filename });
    count++;
  }
}
console.log('Syntax OK: ' + count + ' files');
'@)
    $process.StandardInput.Close()
    $process.WaitForExit()
    if ($process.ExitCode -ne 0) { throw $errText.Result }
    $outText.Result.Trim()
} finally {
    $process.Dispose()
}
