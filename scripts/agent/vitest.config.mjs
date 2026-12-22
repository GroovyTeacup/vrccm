import config from '../../vitest.config.ts';

// Vitest 5 otherwise writes the complete report (including failures) to .vitest/.
export default { ...config, envFile: false, test: { ...config.test, reporters: [['json', { stdout: true }]] } };
