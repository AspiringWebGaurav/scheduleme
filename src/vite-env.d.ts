/// <reference types="vite/client" />
import type { AppBootstrap } from './types';

declare global {
  interface Window {
    __SCHEDULEME_BOOT__?: AppBootstrap;
  }
}

