/*
 * The docs pages' one script (issue #2664), published at /docs.js. The page
 * content is plain HTML in the served page; this only adds two things to it,
 * and a page without script loses only them:
 *
 * - the theme toggle, which stores an explicit choice under the same
 *   `theme` key as the landing page's, so the choice carries between them;
 * - the search box, over /docs-search.json, which `cargo xtask site` builds
 *   from the pages at build time. It is fetched on first use and searched
 *   here, so there is no search server.
 */
(function () {
  'use strict';

  var root = document.documentElement;

  var toggle = document.getElementById('theme-toggle');
  if (toggle) {
    toggle.hidden = false;
    toggle.addEventListener('click', function () {
      var explicit = root.getAttribute('data-theme');
      var dark = explicit
        ? explicit === 'dark'
        : window.matchMedia && window.matchMedia('(prefers-color-scheme: dark)').matches;
      var next = dark ? 'light' : 'dark';
      root.setAttribute('data-theme', next);
      try {
        localStorage.setItem('theme', next);
      } catch (e) {}
    });
  }

  var box = document.getElementById('docs-search');
  var input = document.getElementById('docs-search-input');
  var results = document.getElementById('docs-search-results');
  if (!box || !input || !results || !window.fetch) {
    return;
  }
  box.hidden = false;

  var index = null;
  var loading = null;
  var selected = -1;

  function load() {
    if (!loading) {
      loading = fetch('/docs-search.json')
        .then(function (response) {
          if (!response.ok) {
            throw new Error('search index: HTTP ' + response.status);
          }
          return response.json();
        })
        .then(function (data) {
          index = data.sections.map(function (s) {
            var page = data.pages[s.p];
            return {
              page: page.t,
              url: page.u + (s.a ? '#' + s.a : ''),
              heading: s.h,
              text: s.x,
              hay: (page.t + ' ' + s.h + ' ' + s.x).toLowerCase(),
              head: (page.t + ' ' + s.h).toLowerCase()
            };
          });
        });
    }
    return loading;
  }

  function terms(query) {
    return query.toLowerCase().split(/[^\p{L}\p{N}_-]+/u).filter(function (t) {
      return t.length > 0;
    });
  }

  function count(hay, term) {
    var n = 0;
    var at = hay.indexOf(term);
    while (at !== -1 && n < 5) {
      n += 1;
      at = hay.indexOf(term, at + term.length);
    }
    return n;
  }

  function search(query) {
    var words = terms(query);
    if (!words.length || !index) {
      return [];
    }
    var hits = [];
    index.forEach(function (entry) {
      var score = 0;
      for (var i = 0; i < words.length; i += 1) {
        var n = count(entry.hay, words[i]);
        if (!n) {
          return;
        }
        score += n + (entry.head.indexOf(words[i]) !== -1 ? 10 : 0);
      }
      hits.push({ entry: entry, score: score });
    });
    hits.sort(function (a, b) {
      return b.score - a.score;
    });
    return hits.slice(0, 12).map(function (hit) {
      return hit.entry;
    });
  }

  // A short excerpt around the first term found, with the terms marked. Built
  // from text nodes, never from markup, so nothing in the index is parsed.
  function excerpt(text, words) {
    var lower = text.toLowerCase();
    var at = -1;
    for (var i = 0; i < words.length && at === -1; i += 1) {
      at = lower.indexOf(words[i]);
    }
    var start = Math.max(0, at - 60);
    var piece = (start > 0 ? '…' : '') + text.slice(start, start + 180) + (text.length > start + 180 ? '…' : '');
    var span = document.createElement('span');
    var lowerPiece = piece.toLowerCase();
    var pos = 0;
    while (pos < piece.length) {
      var next = -1;
      var len = 0;
      for (var j = 0; j < words.length; j += 1) {
        var found = lowerPiece.indexOf(words[j], pos);
        if (found !== -1 && (next === -1 || found < next)) {
          next = found;
          len = words[j].length;
        }
      }
      if (next === -1) {
        span.appendChild(document.createTextNode(piece.slice(pos)));
        break;
      }
      span.appendChild(document.createTextNode(piece.slice(pos, next)));
      var mark = document.createElement('mark');
      mark.textContent = piece.slice(next, next + len);
      span.appendChild(mark);
      pos = next + len;
    }
    return span;
  }

  function links() {
    return results.querySelectorAll('a');
  }

  function select(i) {
    var all = links();
    selected = all.length ? (i + all.length) % all.length : -1;
    for (var k = 0; k < all.length; k += 1) {
      all[k].setAttribute('aria-selected', k === selected ? 'true' : 'false');
    }
    if (selected >= 0) {
      all[selected].scrollIntoView({ block: 'nearest' });
    }
  }

  function render() {
    var query = input.value.trim();
    results.textContent = '';
    selected = -1;
    if (!query) {
      results.hidden = true;
      return;
    }
    var words = terms(query);
    var hits = search(query);
    if (!hits.length) {
      var empty = document.createElement('p');
      empty.className = 'searchEmpty';
      empty.textContent = index ? 'No page mentions that.' : 'Loading the search index…';
      results.appendChild(empty);
    }
    hits.forEach(function (hit) {
      var link = document.createElement('a');
      link.href = hit.url;
      link.setAttribute('role', 'option');
      var title = document.createElement('strong');
      title.textContent = hit.heading && hit.heading !== hit.page ? hit.page + ' › ' + hit.heading : hit.page;
      link.appendChild(title);
      link.appendChild(excerpt(hit.text, words));
      results.appendChild(link);
    });
    results.hidden = false;
  }

  input.addEventListener('focus', function () {
    load().then(render, function () {});
  });
  input.addEventListener('input', function () {
    if (index) {
      render();
    } else {
      load().then(render, function () {
        results.textContent = '';
        var failed = document.createElement('p');
        failed.className = 'searchEmpty';
        failed.textContent = 'Search is unavailable right now.';
        results.appendChild(failed);
        results.hidden = false;
      });
    }
  });
  input.addEventListener('keydown', function (event) {
    if (event.key === 'ArrowDown' || event.key === 'ArrowUp') {
      event.preventDefault();
      select(selected + (event.key === 'ArrowDown' ? 1 : -1));
    } else if (event.key === 'Enter') {
      var all = links();
      var target = all[selected >= 0 ? selected : 0];
      if (target) {
        event.preventDefault();
        window.location.href = target.href;
      }
    } else if (event.key === 'Escape') {
      results.hidden = true;
      input.blur();
    }
  });
  document.addEventListener('click', function (event) {
    if (!box.contains(event.target)) {
      results.hidden = true;
    }
  });
  // "/" focuses the search box, unless the reader is typing somewhere.
  document.addEventListener('keydown', function (event) {
    var tag = document.activeElement && document.activeElement.tagName;
    if (event.key === '/' && tag !== 'INPUT' && tag !== 'TEXTAREA' && !event.ctrlKey && !event.metaKey && !event.altKey) {
      event.preventDefault();
      input.focus();
    }
  });
})();
