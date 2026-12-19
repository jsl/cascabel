const input = document.querySelector('input');
input.addEventListener('input', () => {
  const query = input.value.trim().toLowerCase();
  for (const row of document.querySelectorAll('details')) {
    row.hidden = !row.querySelector('summary').textContent.toLowerCase().includes(query);
  }
  document.querySelector('#empty').hidden = !!document.querySelector('details:not([hidden])');
});
for (const block of document.querySelectorAll('.cmd')) {
  const text = block.textContent;
  const button = document.createElement('button');
  button.textContent = 'Copy';
  button.onclick = async () => {
    try {
      await navigator.clipboard.writeText(text);
      button.textContent = 'Copied';
    } catch {
      const range = document.createRange();
      range.selectNodeContents(block.firstChild);
      const selection = window.getSelection();
      selection.removeAllRanges();
      selection.addRange(range);
      button.textContent = document.execCommand('copy') ? 'Copied' : 'Selected';
    }
    setTimeout(() => button.textContent = 'Copy', 1800);
  };
  block.append(button);
}

function revealPackage() {
  const row = document.getElementById(location.hash.slice(1));
  if (!(row instanceof HTMLDetailsElement)) return;
  input.value = '';
  input.dispatchEvent(new Event('input'));
  row.open = true;
  row.scrollIntoView({block: 'start'});
}
window.addEventListener('hashchange', revealPackage);
document.querySelectorAll('a[href^="#"]').forEach(link => {
  link.addEventListener('click', () => {
    if (link.hash === location.hash) revealPackage();
  });
});
revealPackage();
