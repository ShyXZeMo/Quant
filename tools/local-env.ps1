# Optional developer tools, confined to the current PowerShell process.
# Dot-source this file from the source checkout. The native release does not need it.
$quantTools = Join-Path (Split-Path -Parent $PSScriptRoot) '.tools'
if (Test-Path -LiteralPath "$quantTools\cargo\bin\rustup.exe") {
    $env:RUSTUP_HOME = "$quantTools\rustup"
    $env:CARGO_HOME = "$quantTools\cargo"
    $env:Path = "$quantTools\cargo\bin;$quantTools\w64devkit\bin;$env:Path"
    $env:CARGO_TARGET_X86_64_PC_WINDOWS_GNU_RUSTFLAGS = '-C link-self-contained=yes'
}
if (Test-Path -LiteralPath "$quantTools\npm\bin\npm-cli.js") {
    $env:npm_config_cache = "$quantTools\npmcache"
    $env:QUANTXZEMO_NPM_CLI = "$quantTools\npm\bin\npm-cli.js"
}

function Invoke-QuantNpm {
    if ($env:QUANTXZEMO_NPM_CLI) {
        node.exe $env:QUANTXZEMO_NPM_CLI @args
    } else {
        npm.cmd @args
    }
}
