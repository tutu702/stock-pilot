import { Route, Routes } from 'react-router-dom';

import HomePage from './pages/Home';
import HealthProbePage from './pages/HealthProbe';

export default function App() {
  return (
    <Routes>
      <Route path="/" element={<HomePage />} />
      {/* Tiny sanity-check route: confirms the SPA → backend wiring
          (used by Issue #26 smoke tests). */}
      <Route path="/health" element={<HealthProbePage />} />
    </Routes>
  );
}
