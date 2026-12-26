import { $, el } from './dom.js';

const EXAMPLES = [
  { title: 'Ode to Joy', id: 'yEKDTqDM8v8', start: 0, stop: 40 },
  { title: 'Jingle Bells', id: '99HMjt4pdeM', start: 27, stop: 50 },
  { title: 'Never Gonna Give You Up', id: 'SBqpyZISy3w', start: 28.8, stop: 38.6 },
];

const clock = seconds => `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, '0')}`;

function card(example, choose) {
  const { title, id, start, stop } = example;
  const button = el('button', { type: 'button', className: 'button main', textContent: 'Choose' });
  button.setAttribute('aria-label', `Choose ${title}`);
  button.addEventListener('click', () => choose(example));
  return el('li', {},
    el('iframe', {
      title: `${title} on YouTube`,
      // the player refuses to run without knowing the site it is on
      referrerPolicy: 'strict-origin',
      allow: 'encrypted-media; fullscreen; picture-in-picture',
      // whole seconds only
      src: `https://www.youtube-nocookie.com/embed/${id}?start=${Math.floor(start)}&end=${Math.ceil(stop)}&rel=0`,
    }),
    el('div', { className: 'example-row' },
      el('div', {}, el('h3', { textContent: title }), el('p', { textContent: `${clock(start)} to ${clock(stop)}` })),
      button));
}

/** onChoose gets the link and the times of the example. */
export function setUpExamples(onChoose) {
  const box = $('examples');
  const choose = ({ id, start, stop }) => {
    box.close();
    onChoose({ link: `https://www.youtube.com/watch?v=${id}`, start, stop });
  };
  $('showExamples').addEventListener('click', () => {
    $('exampleList').replaceChildren(...EXAMPLES.map(example => card(example, choose)));
    box.showModal();
  });
  $('closeExamples').addEventListener('click', () => box.close());
  // the dark area around the box belongs to it too
  box.addEventListener('click', e => { if (e.target === box) box.close(); });
  // without this, a video would go on playing
  box.addEventListener('close', () => $('exampleList').replaceChildren());
}
