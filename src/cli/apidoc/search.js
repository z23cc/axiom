(function globalSearch(entries) {
  const search = document.getElementById('search');
  const status = document.getElementById('status');
  const results = document.getElementById('results');
  const modules = document.getElementById('modules');
  const initialStatus = status.textContent;
  const index = entries.map(({path, kind, signature, prose, types, url}) => ({
    label: kind + ' ' + path,
    text: (path + ' ' + signature + ' ' + prose).toLowerCase(),
    kind: kind.toLowerCase(),
    types: types.map(type => type.toLowerCase()),
    url
  }));

  function predicate(term) {
    if (term.startsWith('kind:') && !term.startsWith('kind::')) {
      const kind = term.slice(5);
      return item => item.kind === kind;
    }
    if (term.startsWith('type:') && !term.startsWith('type::')) {
      const type = term.slice(5);
      return item => item.types.some(name => name.includes(type));
    }
    return item => item.text.includes(term);
  }

  function filter() {
    const query = search.value.trim().toLowerCase();
    modules.hidden = !!query;
    results.hidden = !query;
    results.replaceChildren();
    if (!query) {
      status.textContent = initialStatus;
      return;
    }
    const tests = query.split(/\s+/).map(predicate);
    for (const item of index) {
      if (!tests.every(test => test(item))) continue;
      const link = document.createElement('a');
      link.href = item.url;
      link.textContent = item.label;
      results.append(link);
    }
    const count = results.childElementCount;
    status.textContent = count ? count + (count === 1 ? ' result' : ' results') : 'No matches';
  }

  search.addEventListener('input', filter);
  document.addEventListener('keydown', event => {
    if (event.ctrlKey || event.altKey || event.metaKey || event.isComposing) return;
    const {key, target} = event;
    if (key === '/' && !target.matches('input, textarea, select') && !target.isContentEditable) {
      event.preventDefault();
      search.focus();
      return;
    }
    if (target !== search && !results.contains(target)) return;
    if (key === 'Escape') {
      event.preventDefault();
      search.value = '';
      filter();
      search.blur();
    } else if (results.firstElementChild) {
      // Focus real links so Enter and assistive technologies use native navigation.
      if (key === 'ArrowDown' || key === 'ArrowUp') {
        event.preventDefault();
        const next = key === 'ArrowDown'
          ? target === search ? results.firstElementChild : target.nextElementSibling
          : target === search ? results.lastElementChild : target.previousElementSibling;
        (next || search).focus();
      } else if (key === 'Enter' && target === search) {
        event.preventDefault();
        results.firstElementChild.click();
      }
    }
  });
  filter();
})
