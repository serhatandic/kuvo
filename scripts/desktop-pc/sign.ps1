# Signs what's shipped on Windows: this one place, for every program of the app's. Kuvo has no
# certificate yet, so they go unsigned. Once it has one, sign each file given here, with a timestamp,
# and throw where one can't be.
#
# build.ps1 calls it twice, in the order signatures need: the app's own programs before they're packed
# into the setup, then the setup itself. (The box's programs in box-release are signed before its
# release is packed: its manifest holds their hashes.)
param([Parameter(Mandatory)][string[]]$Files)
foreach ($file in $Files) { Write-Output "Unsigned: $(Split-Path -Leaf $file)" }
