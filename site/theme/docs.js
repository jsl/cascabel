// Link the title in the docs' top bar to the front page.
const title = document.querySelector('.menu-title')
if (title) { const home = document.createElement('a'); home.href = '/'; home.title = 'Cascabel home'; home.append(...title.childNodes); title.append(home) }
