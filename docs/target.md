# Deployment target checks

The WinPE wizard lists the disk and its existing volumes before an interactive new-computer deployment. Each volume shows its label and used capacity when Windows can read them. A BitLocker-locked volume appears in a warning before disk selection. If Windows cannot provide lock status or disk usage, the preview marks the field as unavailable. Disk and volume details also go to the deployment log before partitioning in unattended deployments.

## Select a disk

With one eligible internal disk, RDT can select it automatically. If there are multiple eligible internal disks or Windows cannot inventory the requested disk, RDT stops before `CLEAN`. For unattended deployments, set `OSDTargetDiskIndex` in `Control/CustomSettings.ini` or the sequence's global variables to the intended disk number, including `0` when appropriate. A partition step's legacy `OSDDiskIndex=0` is treated as its default. A partition step with a non-zero `OSDDiskIndex` partitions that disk, for example a data disk; the step that creates the `OSDisk` volume uses `OSDTargetDiskIndex` when it is set, and Windows is applied to that step's disk. A data disk at index 0 cannot be told from that default, so give a data disk a non-zero index: RDT stops before it erases a disk a second time. Set `OSDAllowUsbDisk=YES` and select the disk explicitly if the target is on USB. RDT excludes the disks that hold `DeployRoot` and `ResourceRoot`, including paths that cross directory mount points. An unverified local deployment root stops disk selection.

Legacy task sequences with `WipeDisk=TRUE` use the same disk selection rules before formatting. RDT formats only fixed volumes whose drive letters belong to the selected disk. The step stops if it cannot verify the target or which disk holds the deployment media. A selected disk with no fixed volumes needs no formatting.

On UEFI hardware, a partition step configured for MBR is rebuilt as a GPT plan. RDT creates a 300 MiB FAT32 EFI System Partition and a 16 MiB Microsoft Reserved partition, then places the existing Windows and other compatible partitions after them. The sequence stops before erasing when it cannot identify a unique Windows NTFS partition or when the layout cannot fit. Partition sizes use invariant decimal syntax. Percentage sizes above `100` are invalid.

When RDT identifies the Windows partition in a corrected layout, its assigned letter becomes `OSDisk` and any custom export is preserved. In WinPE, RDT verifies the Windows and boot volumes on the selected disk before cleanup and again before applying the image. UEFI deployment requires a separate EFI System Partition. During refresh, RDT verifies an explicit `BootPartitionDrive` or assigns a drive letter to the single existing EFI System Partition on the selected disk.

## Machine identities and shared docks

A machine can match `Control/Machines.xml` by serial number, UUID, or MAC address. If two records match, RDT stops the automatic assignment so the technician can correct the data. Use the `MachineMacDenyList` rule to exclude MAC addresses from shared adapters, such as a dock used to deploy several computers. Separate entries with commas, semicolons, or spaces. A blocked MAC does not affect a serial number or UUID match.

```ini
[Default]
MachineMacDenyList=00:11:22:33:44:55,AA-BB-CC-DD-EE-FF
```

## Operating systems, TPM, and applications

RDT compares the processor architecture with the architecture of the configured WIM or ESD image index. The WinPE wizard filters out task sequences whose images target a different architecture. It marks an unavailable image with the reason, such as an inaccessible path or an invalid image index. The engine also checks statically configured images before starting an unattended sequence, and checks the resolved image again at installation.

Set `MinimumTpmVersion=1.2` or `MinimumTpmVersion=2.0` as a rule or as a variable in the sequence's `<globalVarList>`. A sequence can instead declare `<sequence minimumTpmVersion="2.0">`; if both are set they must agree, otherwise the sequence is rejected. The requirement applies to that sequence and is checked before work starts. A compatible TPM must be enabled and active. If firmware disables the TPM or the WinPE image cannot read its state, the sequence reports that it could not verify the requirement.

When the guided editor saves a TPM requirement, it adds a first step that stops older RDT engines before partitioning if they have not validated the policy. Keep this step when editing the XML. For hand-written rules or XML without that step, rebuild the boot WIM and all boot media with the current engine before relying on enforcement.

In the graphical wizard, filter customer profiles by name and select one to display its included applications. In the console wizard, enter `/` followed by a search term to filter the profile names. Entries from `MandatoryApplications` remain selected when editing the optional application list.
