// Preserve bookmarks and the update manifest's three HTML entry points.
// The former laboratory no longer renders another copy of the workspace.
const bookmarks = new Map([
  ['settings', '/#settings'],
  ['overview', '/#overview'],
  ['run', '/#run'],
  ['trading', '/#run'],
  ['strategies', '/#strategies'],
  ['editor', '/#strategies'],
  ['indicators', '/#strategies'],
  ['backtest', '/research/'],
  ['events', '/#events'],
  ['market', '/#strategies'],
  ['jobs', '/research/#records'],
  ['reports', '/research/#records'],
])
location.replace(bookmarks.get(location.hash.slice(1)) ?? '/#overview')
