export const $ = id => document.getElementById(id);

export const COLORS = ['#c74440', '#2d70b3', '#388c46', '#6042a6', '#fa7e19'];

export const plural = (n, word) => `${n} ${word}${n === 1 ? '' : 's'}`;

export function el(tag, props = {}, ...children) {
  const node = Object.assign(document.createElement(tag), props);
  node.append(...children);
  return node;
}
