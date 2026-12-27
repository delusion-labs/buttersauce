/** Bright navigation star & constellation asterism catalog (J2000 RA/Dec in degrees, visual mag, B-V). */

export interface StarEntry {
  name: string;
  ra: number;
  dec: number;
  mag: number;
  bv: number;
  constellation: string;
}

export interface DsoEntry {
  id: string;
  name: string;
  kind: "nebula" | "galaxy" | "cluster";
  ra: number;
  dec: number;
  mag: number;
}

export const BRIGHT_STARS: StarEntry[] = [
  { name: "Sirius", ra: 101.287, dec: -16.716, mag: -1.46, bv: 0.0, constellation: "CMa" },
  { name: "Canopus", ra: 95.988, dec: -52.696, mag: -0.74, bv: 0.15, constellation: "Car" },
  { name: "Arcturus", ra: 213.915, dec: 19.182, mag: -0.05, bv: 1.23, constellation: "Boo" },
  { name: "Vega", ra: 279.235, dec: 38.784, mag: 0.03, bv: 0.0, constellation: "Lyr" },
  { name: "Capella", ra: 79.172, dec: 45.998, mag: 0.08, bv: 0.8, constellation: "Aur" },
  { name: "Rigel", ra: 78.634, dec: -8.202, mag: 0.13, bv: -0.03, constellation: "Ori" },
  { name: "Procyon", ra: 114.825, dec: 5.225, mag: 0.34, bv: 0.42, constellation: "CMi" },
  { name: "Betelgeuse", ra: 88.793, dec: 7.407, mag: 0.42, bv: 1.85, constellation: "Ori" },
  { name: "Achernar", ra: 24.429, dec: -57.237, mag: 0.46, bv: -0.16, constellation: "Eri" },
  { name: "Altair", ra: 297.696, dec: 8.868, mag: 0.76, bv: 0.22, constellation: "Aql" },
  { name: "Aldebaran", ra: 68.98, dec: 16.509, mag: 0.86, bv: 1.54, constellation: "Tau" },
  { name: "Antares", ra: 247.352, dec: -26.432, mag: 0.96, bv: 1.83, constellation: "Sco" },
  { name: "Spica", ra: 201.298, dec: -11.161, mag: 0.97, bv: -0.23, constellation: "Vir" },
  { name: "Pollux", ra: 116.329, dec: 28.026, mag: 1.14, bv: 1.0, constellation: "Gem" },
  { name: "Fomalhaut", ra: 344.413, dec: -29.622, mag: 1.16, bv: 0.09, constellation: "PsA" },
  { name: "Deneb", ra: 310.358, dec: 45.28, mag: 1.25, bv: 0.09, constellation: "Cyg" },
  { name: "Regulus", ra: 152.093, dec: 11.967, mag: 1.35, bv: -0.11, constellation: "Leo" },
  { name: "Adhara", ra: 104.656, dec: -28.972, mag: 1.5, bv: -0.21, constellation: "CMa" },
  { name: "Castor", ra: 113.649, dec: 31.888, mag: 1.58, bv: 0.03, constellation: "Gem" },
  { name: "Bellatrix", ra: 81.283, dec: 6.35, mag: 1.64, bv: -0.22, constellation: "Ori" },
  { name: "Elnath", ra: 81.573, dec: 28.607, mag: 1.65, bv: -0.13, constellation: "Tau" },
  { name: "Alnilam", ra: 84.053, dec: -1.202, mag: 1.69, bv: -0.18, constellation: "Ori" },
  { name: "Alnair", ra: 332.058, dec: -46.961, mag: 1.74, bv: -0.13, constellation: "Gru" },
  { name: "Alnitak", ra: 85.19, dec: -1.943, mag: 1.77, bv: -0.2, constellation: "Ori" },
  { name: "Alioth", ra: 193.507, dec: 55.96, mag: 1.77, bv: -0.02, constellation: "UMa" },
  { name: "Dubhe", ra: 165.932, dec: 61.751, mag: 1.79, bv: 1.07, constellation: "UMa" },
  { name: "Mirfak", ra: 51.081, dec: 49.861, mag: 1.8, bv: 0.48, constellation: "Per" },
  { name: "Wezen", ra: 107.098, dec: -26.393, mag: 1.84, bv: 0.67, constellation: "CMa" },
  { name: "Sargas", ra: 264.33, dec: -42.998, mag: 1.87, bv: 0.4, constellation: "Sco" },
  { name: "Kaus Australis", ra: 276.043, dec: -34.385, mag: 1.85, bv: -0.03, constellation: "Sgr" },
  { name: "Alkaid", ra: 206.885, dec: 49.313, mag: 1.86, bv: -0.19, constellation: "UMa" },
  { name: "Menkalinan", ra: 89.882, dec: 44.947, mag: 1.9, bv: 0.03, constellation: "Aur" },
  { name: "Alhena", ra: 99.428, dec: 16.399, mag: 1.93, bv: 0.0, constellation: "Gem" },
  { name: "Polaris", ra: 37.954, dec: 89.264, mag: 1.98, bv: 0.6, constellation: "UMi" },
  { name: "Mirzam", ra: 95.675, dec: -17.956, mag: 1.98, bv: -0.24, constellation: "CMa" },
  { name: "Alphard", ra: 141.897, dec: -8.659, mag: 1.98, bv: 1.44, constellation: "Hya" },
  { name: "Hamal", ra: 31.793, dec: 23.462, mag: 2.0, bv: 1.15, constellation: "Ari" },
  { name: "Algieba", ra: 154.993, dec: 19.842, mag: 2.01, bv: 1.13, constellation: "Leo" },
  { name: "Saiph", ra: 86.939, dec: -9.67, mag: 2.06, bv: -0.17, constellation: "Ori" },
  { name: "Alpheratz", ra: 2.097, dec: 29.09, mag: 2.06, bv: -0.11, constellation: "And" },
  { name: "Mirach", ra: 17.433, dec: 35.62, mag: 2.06, bv: 1.58, constellation: "And" },
  { name: "Kochab", ra: 222.676, dec: 74.156, mag: 2.08, bv: 1.47, constellation: "UMi" },
  { name: "Rasalhague", ra: 263.734, dec: 12.56, mag: 2.08, bv: 0.15, constellation: "Oph" },
  { name: "Almach", ra: 30.975, dec: 42.33, mag: 2.1, bv: 1.37, constellation: "And" },
  { name: "Denebola", ra: 177.265, dec: 14.572, mag: 2.14, bv: 0.09, constellation: "Leo" },
  { name: "Algol", ra: 47.042, dec: 40.956, mag: 2.12, bv: -0.05, constellation: "Per" },
  { name: "Sadr", ra: 305.557, dec: 40.257, mag: 2.2, bv: 0.67, constellation: "Cyg" },
  { name: "Mintaka", ra: 83.002, dec: -0.299, mag: 2.23, bv: -0.22, constellation: "Ori" },
  { name: "Schedar", ra: 10.127, dec: 56.537, mag: 2.24, bv: 1.17, constellation: "Cas" },
  { name: "Eltanin", ra: 269.152, dec: 51.489, mag: 2.24, bv: 1.52, constellation: "Dra" },
  { name: "Mizar", ra: 200.981, dec: 54.925, mag: 2.27, bv: 0.02, constellation: "UMa" },
  { name: "Caph", ra: 2.295, dec: 59.15, mag: 2.27, bv: 0.34, constellation: "Cas" },
  { name: "Merak", ra: 165.46, dec: 56.382, mag: 2.37, bv: -0.02, constellation: "UMa" },
  { name: "Izar", ra: 221.247, dec: 27.074, mag: 2.37, bv: 0.97, constellation: "Boo" },
  { name: "Enif", ra: 326.046, dec: 9.875, mag: 2.38, bv: 1.52, constellation: "Peg" },
  { name: "Gamma Cas", ra: 14.177, dec: 60.717, mag: 2.47, bv: -0.15, constellation: "Cas" },
  { name: "Phecda", ra: 178.458, dec: 53.695, mag: 2.44, bv: 0.0, constellation: "UMa" },
  { name: "Markab", ra: 346.19, dec: 15.205, mag: 2.49, bv: -0.04, constellation: "Peg" },
  { name: "Gienah", ra: 311.553, dec: 33.97, mag: 2.46, bv: 1.03, constellation: "Cyg" },
  { name: "Ruchbah", ra: 21.454, dec: 60.235, mag: 2.68, bv: 0.13, constellation: "Cas" },
  { name: "Segin", ra: 28.599, dec: 63.67, mag: 3.35, bv: -0.15, constellation: "Cas" },
  { name: "Megrez", ra: 183.857, dec: 57.033, mag: 3.31, bv: 0.08, constellation: "UMa" },
  { name: "Albireo", ra: 292.68, dec: 27.96, mag: 3.05, bv: 1.13, constellation: "Cyg" },
  { name: "Fawaris", ra: 296.244, dec: 45.131, mag: 2.87, bv: -0.02, constellation: "Cyg" },
  { name: "Sheliak", ra: 282.52, dec: 33.363, mag: 3.52, bv: 0.0, constellation: "Lyr" },
  { name: "Sulafat", ra: 284.736, dec: 32.69, mag: 3.25, bv: -0.05, constellation: "Lyr" },
  { name: "Tarazed", ra: 296.565, dec: 10.613, mag: 2.72, bv: 1.52, constellation: "Aql" },
  { name: "Alshain", ra: 298.828, dec: 6.407, mag: 3.71, bv: 0.86, constellation: "Aql" },
  { name: "Scheat", ra: 345.944, dec: 28.083, mag: 2.42, bv: 1.67, constellation: "Peg" },
  { name: "Algenib", ra: 3.309, dec: 15.184, mag: 2.83, bv: -0.23, constellation: "Peg" },
  { name: "Zosma", ra: 168.527, dec: 20.524, mag: 2.56, bv: 0.12, constellation: "Leo" },
  { name: "Muphrid", ra: 208.671, dec: 18.398, mag: 2.68, bv: 0.58, constellation: "Boo" },
  { name: "Nekkar", ra: 225.486, dec: 40.391, mag: 3.5, bv: 0.97, constellation: "Boo" },
  { name: "Seginus", ra: 218.019, dec: 38.308, mag: 3.03, bv: 0.19, constellation: "Boo" },
  { name: "Zeta Ori", ra: 85.19, dec: -1.943, mag: 1.77, bv: -0.2, constellation: "Ori" },
  { name: "Pherkad", ra: 230.182, dec: 71.834, mag: 3.05, bv: 0.05, constellation: "UMi" },
];

export const CONSTELLATION_LINES: Array<{ name: string; edges: Array<[string, string]> }> = [
  {
    name: "Orion",
    edges: [
      ["Betelgeuse", "Bellatrix"],
      ["Betelgeuse", "Alnitak"],
      ["Bellatrix", "Mintaka"],
      ["Mintaka", "Alnilam"],
      ["Alnilam", "Alnitak"],
      ["Mintaka", "Rigel"],
      ["Alnitak", "Saiph"],
      ["Rigel", "Saiph"],
    ],
  },
  {
    name: "Ursa Major",
    edges: [
      ["Dubhe", "Merak"],
      ["Merak", "Phecda"],
      ["Phecda", "Megrez"],
      ["Megrez", "Dubhe"],
      ["Megrez", "Alioth"],
      ["Alioth", "Mizar"],
      ["Mizar", "Alkaid"],
    ],
  },
  {
    name: "Cassiopeia",
    edges: [
      ["Caph", "Schedar"],
      ["Schedar", "Gamma Cas"],
      ["Gamma Cas", "Ruchbah"],
      ["Ruchbah", "Segin"],
    ],
  },
  {
    name: "Cygnus",
    edges: [
      ["Deneb", "Sadr"],
      ["Sadr", "Albireo"],
      ["Fawaris", "Sadr"],
      ["Sadr", "Gienah"],
    ],
  },
  {
    name: "Lyra",
    edges: [
      ["Vega", "Sheliak"],
      ["Vega", "Sulafat"],
      ["Sheliak", "Sulafat"],
    ],
  },
  {
    name: "Aquila",
    edges: [
      ["Tarazed", "Altair"],
      ["Altair", "Alshain"],
    ],
  },
  {
    name: "Pegasus",
    edges: [
      ["Alpheratz", "Scheat"],
      ["Scheat", "Markab"],
      ["Markab", "Algenib"],
      ["Algenib", "Alpheratz"],
      ["Markab", "Enif"],
    ],
  },
  {
    name: "Andromeda",
    edges: [
      ["Alpheratz", "Mirach"],
      ["Mirach", "Almach"],
    ],
  },
  {
    name: "Leo",
    edges: [
      ["Regulus", "Algieba"],
      ["Algieba", "Zosma"],
      ["Zosma", "Denebola"],
      ["Regulus", "Denebola"],
    ],
  },
  {
    name: "Bootes",
    edges: [
      ["Arcturus", "Izar"],
      ["Izar", "Seginus"],
      ["Seginus", "Nekkar"],
      ["Arcturus", "Muphrid"],
    ],
  },
  {
    name: "Ursa Minor",
    edges: [
      ["Kochab", "Pherkad"],
      ["Polaris", "Kochab"],
    ],
  },
];

export const DEEP_SKY_OBJECTS: DsoEntry[] = [
  { id: "M42", name: "Orion Nebula", kind: "nebula", ra: 83.822, dec: -5.391, mag: 4.0 },
  { id: "M31", name: "Andromeda Galaxy", kind: "galaxy", ra: 10.685, dec: 41.269, mag: 3.4 },
  { id: "M45", name: "Pleiades", kind: "cluster", ra: 56.75, dec: 24.117, mag: 1.6 },
  { id: "M13", name: "Hercules Cluster", kind: "cluster", ra: 250.423, dec: 36.461, mag: 5.8 },
];

/** Map B-V color index to a realistic star tint. */
export function bvToRgb(bv: number): string {
  if (bv < -0.1) return "#9bb8ff";
  if (bv < 0.15) return "#cad8ff";
  if (bv < 0.45) return "#f5f7ff";
  if (bv < 0.85) return "#fff1d0";
  if (bv < 1.35) return "#ffd29b";
  return "#ff9e74";
}

