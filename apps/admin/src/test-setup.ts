// jsdom 没有实现、但 Ant Design 需要的浏览器接口
window.matchMedia ??= (query: string) =>
  ({
    matches: false,
    media: query,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
  }) as unknown as MediaQueryList;

globalThis.ResizeObserver ??= class {
  observe() {}
  unobserve() {}
  disconnect() {}
};

// jsdom 不支持读取伪元素的样式，会打印大量警告
const original = window.getComputedStyle;
window.getComputedStyle = (el) => original(el);
