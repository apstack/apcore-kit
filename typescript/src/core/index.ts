// Portable Core entry point, re-exported from `apcore-js`.
//
// Import `apcore-js` directly when only the runtime is needed. This path exists
// so a project can depend on `apcore-kit` alone and still reach Core through one
// package. Node-only entries live under `apcore-kit/core/<name>`.
export * from 'apcore-js/core';
