import './fonts';
import './tokens.css';
import './base.css';
import './site.css';
import { startCode } from './code';
import { startCopy } from './copy';
import { startCopyItself } from './copy-itself';
import { startHeat } from './heat';
import { startInstall } from './install';
import { startMistakes } from './mistakes';
import { startMotion } from './motion';

startMotion();
startCode();
startCopy();
startCopyItself();
startInstall();
startMistakes();

const heat = document.querySelector<HTMLCanvasElement>('#heat');
const picture = document.querySelector<HTMLImageElement>('#plate');
if (heat && picture) {
  startHeat(heat, picture, document.querySelector('#time'), document.querySelector('#pause')).catch((reason: unknown) => {
    heat.hidden = true;
    console.warn('The heat did not start. The picture stays.', reason);
  });
}
