import tailwindcss from '@tailwindcss/vite';
import adapter from '@sveltejs/adapter-static';
import { sveltekit } from '@sveltejs/kit/vite';
import { defineConfig, loadEnv } from 'vite';

export default defineConfig(({ mode }) => {
	const env = loadEnv(mode, '.', '');
	const apiTarget = env.VITE_API_TARGET || 'http://127.0.0.1:6487';

	return {
		plugins: [
			tailwindcss(),
			sveltekit({
				compilerOptions: {
					// Force runes mode for the project, except for libraries. Can be removed in svelte 6.
					runes: ({ filename }) =>
						filename.split(/[/\\]/).includes('node_modules') ? undefined : true
				},
				adapter: adapter({
					pages: '../dist',
					assets: '../dist',
					fallback: 'index.html',
					precompress: false,
					strict: false
				})
			})
		],
		server: {
			proxy: {
				'/api': {
					target: apiTarget,
					changeOrigin: true
				},
				'/docs': {
					target: apiTarget,
					changeOrigin: true
				}
			}
		}
	};
});
