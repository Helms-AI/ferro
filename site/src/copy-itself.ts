import { reducedMotion } from './motion';

type Stage = 'held' | 'empty' | 'awake';

/** The worker puts the last piece into its copy: once when the page opens, and again with the button. */
export function startCopyItself(): void {
  const scene = document.querySelector<HTMLElement>('#itself');
  const piece = scene?.querySelector<HTMLElement>('.piece');
  const again = document.querySelector<HTMLButtonElement>('#again');
  if (!scene || !piece || !again) return;
  const show = (stage: Stage): void => { scene.dataset['stage'] = stage; };
  const wait = (time: number): Promise<void> => new Promise(done => { setTimeout(done, time); });
  let busy = false;

  const build = async (pause: number): Promise<void> => {
    if (busy || reducedMotion.matches) return;
    busy = true;
    show('held');
    await wait(pause);
    show('empty');
    await piece.animate([
      { transform: 'translate(89.3%, 125.5%)', easing: 'cubic-bezier(0.3, 0, 0.3, 1)' },
      { transform: 'translate(34%, 0%)', offset: 0.68, easing: 'cubic-bezier(0.5, 0, 0.2, 1)' },
      { transform: 'none' },
    ], { duration: 1100 }).finished;
    show('awake');
    busy = false;
  };
  const offer = (): void => { again.hidden = reducedMotion.matches; if (reducedMotion.matches) show('awake'); };
  again.addEventListener('click', () => void build(500));
  reducedMotion.addEventListener('change', offer);
  offer();
  const pictures = [...scene.querySelectorAll('img')];
  void Promise.all(pictures.map(picture => picture.decode())).then(() => build(1100), () => show('awake'));
}
