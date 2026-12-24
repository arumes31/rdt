# Tests for the hardware model in the finish summary, which the server's driver coverage report reads.
Write-Host "`n-- Driver model in the finish summary --"
$driverModule = Get-Module Rdt
$driverModel = { param($v) & $driverModule { param($v) $m = Get-RdtDriverModel $v; "$($m.Make)|$($m.Model)|$($m.Pack)" } $v }
Assert-Equal 'LENOVO|21CB0012GE|Lenovo 21CB' (& $driverModel @{ Make = 'LENOVO'; Model = '21CB0012GE'; DriverPack = 'Lenovo\21ZZ' }) 'the model is the PC''s own, not the pack chosen for it'
Assert-Equal 'Dell Inc.|Latitude 7440|Dell 0C09' (& $driverModel @{ Make = 'Dell Inc.'; Model = 'Latitude 7440'; SystemSKU = '0c09' }) 'Dell goes by its system SKU'
Assert-Equal 'HP|HP ProBook 445 G7|HP 8A8E' (& $driverModel @{ Make = 'HP'; Model = 'HP ProBook 445 G7'; Product = '8A8E' }) 'HP goes by its board'
Assert-Equal 'Example|Tablet 1|' (& $driverModel @{ Make = 'Example'; Model = 'Tablet 1' }) 'another make has no pack to download'
Assert-Equal '||' (& $driverModel @{}) 'missing facts are empty'
$driverSummary = & $driverModule { New-RdtFinishSummary -Variables @{ Make = 'LENOVO'; Model = '21CB0012GE' } -Succeeded }
Assert-Equal 'Lenovo 21CB' $driverSummary.DriverModel.Pack 'the finish summary names the model'
