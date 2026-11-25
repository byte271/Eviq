// Debounce: call `fn` once, `wait` ms after the last call.
export function debounce(fn, wait) {
  let timer = null;
  let lastArgs = null;
  const debounced = (...args) => {
    lastArgs = args;
    if (timer === null) {
      timer = setTimeout(() => {
        fn(...lastArgs);
        timer = null;
      }, wait);
    }
    // If a timer is already running, do nothing.
  };
  debounced.cancel = () => {
    if (timer !== null) {
      clearTimeout(timer);
      timer = null;
    }
    lastArgs = null;
  };
  return debounced;
}
