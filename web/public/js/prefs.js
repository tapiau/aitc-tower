// Mirrors aitc-tower-* localStorage keys to the server. Loaded synchronously so modules see restored values on startup.
(function () {
  var P = 'aitc-tower-';
  var x = new XMLHttpRequest();
  try {
    x.open('GET', '/api/ui-prefs', false);
    x.send();
    if (x.status === 200) {
      var server = JSON.parse(x.responseText) || {};
      Object.keys(server).forEach(function (k) {
        if (k.indexOf(P) === 0) localStorage.setItem(k, server[k]);
      });
      // Keys that exist only locally (first run after upgrade) are pushed up.
      for (var i = 0; i < localStorage.length; i++) {
        var k = localStorage.key(i);
        if (k.indexOf(P) === 0 && !(k in server)) push(k, localStorage.getItem(k));
      }
    }
  } catch (e) { /* offline: fall back to localStorage only */ }

  function push(key, value) {
    fetch('/api/ui-prefs', { method: 'PUT', headers: { 'Content-Type': 'application/json' }, body: JSON.stringify({ key: key, value: value }), keepalive: true }).catch(function () {});
  }
  var set = Storage.prototype.setItem, del = Storage.prototype.removeItem;
  Storage.prototype.setItem = function (k, v) {
    set.call(this, k, v);
    if (this === localStorage && String(k).indexOf(P) === 0) push(k, String(v));
  };
  Storage.prototype.removeItem = function (k) {
    del.call(this, k);
    if (this === localStorage && String(k).indexOf(P) === 0) push(k, null);
  };
})();
