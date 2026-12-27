# For the draft of #493 alone: the processes of Azurite that the tests left,
# and whether what started each still runs.
$all = Get-CimInstance Win32_Process
$all | Where-Object { $_.CommandLine -match 'azurite' } | ForEach-Object {
  $parent = $_.ParentProcessId
  $by = $all | Where-Object { $_.ProcessId -eq $parent }
  $state = if ($by) { $by.Name } else { 'ended' }
  "left: $($_.ProcessId) $($_.Name), started by $parent ($state): $($_.CommandLine)"
}
