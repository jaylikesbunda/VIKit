/** @type {import('tailwindcss').Config} */
module.exports = {
  content: ['./index.html', './src/**/*.{ts,tsx}'],
  theme: {
    extend: {
      colors: {
        ink: {
          950: '#0e0f11',
          925: '#111215',
          900: '#141518',
          850: '#18191d',
          800: '#1e2024',
          750: '#24262b',
          700: '#2c2f35',
          600: '#3b3f46',
        },
        mist: {
          50: '#f5f6f7',
          100: '#e6e8ea',
          200: '#c9cdd2',
          300: '#a4aab1',
          400: '#81878f',
          500: '#646a72',
          600: '#4b5057',
        },
      },
      boxShadow: {
        soft: '0 12px 32px rgba(0, 0, 0, 0.35)',
        card: '0 1px 0 rgba(255,255,255,0.03) inset, 0 1px 2px rgba(0,0,0,0.3)',
      },
    },
  },
  plugins: [],
};
