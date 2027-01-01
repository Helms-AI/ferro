/** Radios in `[data-mistakes]` open the sample with the same name. Without this, every sample shows. */
export function startMistakes(): void {
  for (const box of document.querySelectorAll<HTMLElement>('[data-mistakes]')) {
    const show = (name: string): void => {
      for (const sample of box.querySelectorAll<HTMLElement>('[data-mistake]')) sample.hidden = sample.dataset['mistake'] !== name;
    };
    for (const choice of box.querySelectorAll<HTMLInputElement>('input[type="radio"]')) {
      choice.addEventListener('change', () => show(choice.value));
      if (choice.checked) show(choice.value);
    }
  }
}
