import './fonts';
import './tokens.css';
import './base.css';
import './site.css';
import { startCode } from './code';
import { startCopy } from './copy';
import { startHeat } from './heat';
import { startInstall } from './install';
import { startMistakes } from './mistakes';
import { startMotion } from './motion';

startMotion();
startCode();
startCopy();
startInstall();
startMistakes();

const plate = document.querySelector<HTMLCanvasElement>('#heat');
const picture = document.querySelector<HTMLImageElement>('#plate img');
if (plate && picture) {
  let stop = new AbortController(), shown = '';
  const start = (): void => {
    if (!picture.complete || picture.currentSrc === shown) return;
    shown = picture.currentSrc;
    stop.abort();
    stop = new AbortController();
    startHeat(plate, picture, document.querySelector('#time'), document.querySelector('#pause'), stop.signal).catch((reason: unknown) => {
      plate.hidden = true;
      console.warn('The heat did not start. The picture stays.', reason);
    });
  };
  start();
  // An upright screen gets another picture, with its channels in other places.
  picture.addEventListener('load', start);
}
