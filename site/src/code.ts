const WORDS = /(\/\/\/?.*$)|("(?:[^"\\]|\\.)*")|\b(namespace|pub|priv|fn|let|while|if|else|match|enum|struct|test|assert|mut|move|service|layer|provide|needs|fails|fail|catch|try|return|scope|fork)\b|\b(\d[\d_.]*(?:u8|u64|i32|f64)?)\b/gm;

const escaped = (text: string): string => text.replaceAll('&', '&amp;').replaceAll('<', '&lt;');

/** Marks comments, text and keywords in each `code[data-ferro]`. The words are the same without it. */
export function startCode(): void {
  for (const block of document.querySelectorAll<HTMLElement>('code[data-ferro]')) {
    const source = block.textContent ?? '';
    let html = '', at = 0;
    for (const found of source.matchAll(WORDS)) {
      const kind = found[1] ? 'note' : found[2] ? 'text' : found[3] ? 'word' : 'number';
      html += `${escaped(source.slice(at, found.index))}<span class="${kind}">${escaped(found[0])}</span>`;
      at = found.index + found[0].length;
    }
    block.innerHTML = html + escaped(source.slice(at));
  }
}
