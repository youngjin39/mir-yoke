# Native Windows guidance entrypoint. Automated bootstrap runs on macOS, Linux, or WSL.
[CmdletBinding()]
param(
    [string]$Slug,
    [string]$Profile,
    [string]$Purpose,
    [string[]]$Stack,
    [string[]]$Archive,
    [switch]$Json,
    [switch]$Finalize,
    [switch]$ArchitectureInitialized,
    [switch]$SkipCapabilityActivation,
    [switch]$AllowIncomplete,
    [string]$StorageRoot
)

[Console]::Error.WriteLine(
    "Native Windows automated bootstrap is unsupported. " +
    "Install Mir Yoke for the account with install.sh and run 'mir init guide <folder>'. " +
    "Or run setup.sh inside WSL, or use agent-guided existing-repository/reference adaptation."
)
exit 1
