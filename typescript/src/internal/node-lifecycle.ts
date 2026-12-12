import { AsyncLocalStorage } from 'node:async_hooks';
import { LifecycleCallbacks, type LifecycleCallbackScope } from 'apcore-js';

export function createNodeLifecycleCallbacks(): LifecycleCallbacks {
  return new LifecycleCallbacks(new AsyncLocalStorage<LifecycleCallbackScope>());
}
