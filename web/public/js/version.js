// Load build version info (commit, branch, version)
export async function loadVersion() {
  try {
    const res = await fetch('/api/version');
    if (!res.ok) throw new Error(`${res.status}`);
    
    const data = await res.json();
    const badge = document.getElementById('version-badge');
    if (badge) {
      let text = data.version;
      if (data.branch && data.branch !== 'unknown') {
        text += ` (${data.branch})`;
      }
      if (data.commit && data.commit !== 'unknown') {
        badge.title = `${text}\nCommit: ${data.commit}`;
      } else {
        badge.title = text;
      }
      badge.textContent = text;
      badge.hidden = false;
    }
  } catch (err) {
    console.warn('version: failed to load:', err);
  }
}
