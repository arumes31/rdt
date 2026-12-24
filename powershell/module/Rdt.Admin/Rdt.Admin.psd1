@{
    RootModule           = 'Rdt.Admin.psm1'
    ModuleVersion        = '0.1.0'
    GUID                 = '0f7f3c52-6c0b-4b3e-9f0b-2f4b7c1d5a91'
    Author               = 'arumes31'
    Copyright            = '(c) arumes31. MIT License.'
    Description          = 'Administers an RDT (Rust Deployment Toolkit) server through its web API.'
    PowerShellVersion    = '5.1'
    CompatiblePSEditions = @('Desktop', 'Core')
    FunctionsToExport    = @(
        'Connect-RdtServer', 'Disconnect-RdtServer', 'Invoke-RdtApi', 'Undo-RdtChange'
        'Get-RdtServerStatus', 'Get-RdtServerSetting', 'Set-RdtServerSetting', 'Get-RdtAuditEntry'
        'Get-RdtMachine', 'New-RdtMachine', 'Set-RdtMachine', 'Remove-RdtMachine', 'Import-RdtMachine', 'Export-RdtMachine'
        'Get-RdtTaskSequence', 'New-RdtTaskSequence', 'Set-RdtTaskSequence', 'Remove-RdtTaskSequence'
        'Get-RdtOperatingSystem'
        'Get-RdtApplication', 'New-RdtApplication', 'Set-RdtApplication', 'Remove-RdtApplication', 'Add-RdtApplication'
        'Get-RdtDeployment', 'Remove-RdtDeployment', 'Get-RdtDeploymentHistory', 'Get-RdtDeploymentLog'
        'Get-RdtSite', 'New-RdtSite', 'Set-RdtSite', 'Approve-RdtSite', 'Block-RdtSite', 'Unblock-RdtSite', 'Remove-RdtSite'
        'Set-RdtAvailability'
        'Get-RdtRule', 'Set-RdtRule', 'Remove-RdtRule', 'Test-RdtRule'
    )
    CmdletsToExport      = @()
    VariablesToExport    = @()
    AliasesToExport      = @()
    PrivateData          = @{
        PSData = @{
            Tags       = @('Windows', 'Deployment', 'RDT')
            LicenseUri = 'https://github.com/arumes31/rdt/blob/main/LICENSE'
            ProjectUri = 'https://github.com/arumes31/rdt'
        }
    }
}
