// Offline MIT port of @winkfold/avatars@2.0.0 (MIT License).
'use strict';

const SVG_NS = 'http://www.w3.org/2000/svg';
const ALLOWED_TAGS = new Set(['svg', 'g', 'rect', 'path', 'circle', 'polygon']);
const MAX_TRACKED = 48;

const AGENT_PALETTE = [
  '#108DFB', '#743FE5', '#00D85A', '#FF6A00', '#FA167F',
  '#F5B700', '#00C2D1', '#0077B6', '#00B4D8', '#2EC4B6',
];
const HUMAN_PALETTE = [
  '#F2B562', '#EE774D', '#F4D35E', '#F7A072', '#E88D67', '#E6B89C',
  '#E6CCB2', '#DDB892', '#B08968', '#A3B18A', '#93A8AC', '#D4A373', '#CB997E',
];

const BLOCKS = [
  {"id":"blocks/bright-eyed","slug":"bright-eyed","name":"Bright Eyed","nodes":[["rect",{"width":200,"height":200,"rx":28,"fill":"__BG__"}],["g",{},[["g",{"class":"wf-eye"},[["rect",{"x":20,"y":58,"width":66,"height":66,"rx":13,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["rect",{"x":27,"y":67,"width":52,"height":50,"rx":8,"fill":"#1F1F1F"}]]]]],["g",{"class":"wf-eye"},[["rect",{"x":102,"y":44,"width":78,"height":78,"rx":15,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["rect",{"x":111,"y":54,"width":60,"height":58,"rx":9,"fill":"#1F1F1F"}]]]]],["path",{"d":"M 66 150 Q 104 180 138 144","fill":"none","stroke":"#1F1F1F","stroke-width":15,"stroke-linecap":"butt"}]]]]},
  {"id":"blocks/tall-deadpan","slug":"tall-deadpan","name":"Tall Deadpan","nodes":[["rect",{"width":200,"height":200,"rx":28,"fill":"__BG__"}],["g",{},[["g",{"class":"wf-eye"},[["rect",{"x":20,"y":24,"width":76,"height":148,"rx":15,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["rect",{"x":31,"y":88,"width":54,"height":50,"rx":9,"fill":"#1F1F1F"}]]]]],["g",{"class":"wf-eye"},[["rect",{"x":110,"y":34,"width":68,"height":132,"rx":14,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["rect",{"x":125,"y":104,"width":38,"height":36,"rx":8,"fill":"#1F1F1F"}]]]]]]]]},
  {"id":"blocks/side-eye-smirk","slug":"side-eye-smirk","name":"Side-Eye Smirk","nodes":[["rect",{"width":200,"height":200,"rx":28,"fill":"__BG__"}],["g",{},[["rect",{"x":24,"y":36,"width":74,"height":15,"rx":0,"fill":"#1F1F1F"}],["rect",{"x":122,"y":36,"width":50,"height":15,"rx":0,"fill":"#1F1F1F"}],["rect",{"x":24,"y":70,"width":72,"height":42,"rx":12,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["path",{"d":"M 36 70 H 46 A 6 6 0 0 1 52 76 V 106 A 6 6 0 0 1 46 112 H 36 A 12 12 0 0 1 24 100 V 82 A 12 12 0 0 1 36 70 Z","fill":"#1F1F1F"}]]],["rect",{"x":122,"y":75,"width":46,"height":32,"rx":10,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["path",{"d":"M 132 75 H 138 A 5 5 0 0 1 143 80 V 102 A 5 5 0 0 1 138 107 H 132 A 10 10 0 0 1 122 97 V 85 A 10 10 0 0 1 132 75 Z","fill":"#1F1F1F"}]]],["g",{},[["path",{"d":"M 94 160 L 138 154","fill":"none","stroke":"#1F1F1F","stroke-width":10,"stroke-linecap":"butt"}],["path",{"d":"M 156 136 A 18 18 0 0 0 156 172","fill":"none","stroke":"#1F1F1F","stroke-width":10,"stroke-linecap":"butt"}]]]]]]},
  {"id":"blocks/manic-glee","slug":"manic-glee","name":"Manic Glee","nodes":[["rect",{"width":200,"height":200,"rx":28,"fill":"__BG__"}],["g",{},[["rect",{"x":18,"y":18,"width":84,"height":96,"rx":17,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["rect",{"x":48,"y":46,"width":46,"height":46,"rx":9,"fill":"#1F1F1F"}]]],["rect",{"x":118,"y":40,"width":56,"height":56,"rx":14,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["rect",{"x":123,"y":66,"width":20,"height":20,"rx":5,"fill":"#1F1F1F"}]]],["path",{"d":"M 32 124 L 136 142 C 128 178, 48 182, 32 124 Z","fill":"#1F1F1F"}]]]]},
  {"id":"blocks/unbothered-lids","slug":"unbothered-lids","name":"Unbothered Lids","nodes":[["rect",{"width":200,"height":200,"rx":28,"fill":"__BG__"}],["g",{},[["path",{"d":"M 22 56 H 92 V 100 A 14 14 0 0 1 78 114 H 36 A 14 14 0 0 1 22 100 Z","fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["path",{"d":"M 38 56 H 74 V 88 A 7 7 0 0 1 67 95 H 45 A 7 7 0 0 1 38 88 Z","fill":"#1F1F1F"}]]],["g",{"class":"wf-eye"},[["rect",{"x":18,"y":16,"width":78,"height":34,"fill":"__BG__"}],["rect",{"x":18,"y":48,"width":78,"height":14,"rx":0,"fill":"#1F1F1F"}]]],["path",{"d":"M 108 74 H 178 V 118 A 14 14 0 0 1 164 132 H 122 A 14 14 0 0 1 108 118 Z","fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["path",{"d":"M 129 74 H 157 V 102 A 6 6 0 0 1 151 108 H 135 A 6 6 0 0 1 129 102 Z","fill":"#1F1F1F"}]]],["g",{"class":"wf-eye"},[["rect",{"x":104,"y":34,"width":78,"height":34,"fill":"__BG__"}],["rect",{"x":104,"y":66,"width":78,"height":14,"rx":0,"fill":"#1F1F1F"}]]],["rect",{"x":52,"y":156,"width":52,"height":12,"rx":0,"fill":"#1F1F1F"}]]]]},
  {"id":"blocks/shocked-monolith","slug":"shocked-monolith","name":"Shocked Monolith","nodes":[["rect",{"width":200,"height":200,"rx":28,"fill":"__BG__"}],["g",{},[["rect",{"x":20,"y":18,"width":74,"height":104,"rx":16,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["rect",{"x":40,"y":54,"width":34,"height":34,"rx":8,"fill":"#1F1F1F"}]]],["rect",{"x":110,"y":32,"width":68,"height":86,"rx":14,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["rect",{"x":132,"y":59,"width":24,"height":24,"rx":6,"fill":"#1F1F1F"}]]],["rect",{"x":86,"y":132,"width":32,"height":48,"rx":8,"fill":"#1F1F1F"}]]]]},
  {"id":"blocks/mischievous-plot","slug":"mischievous-plot","name":"Mischievous Plot","nodes":[["rect",{"width":200,"height":200,"rx":28,"fill":"__BG__"}],["g",{},[["path",{"d":"M 22 54 L 92 64","fill":"none","stroke":"#1F1F1F","stroke-width":13,"stroke-linecap":"butt"}],["path",{"d":"M 108 42 L 146 34 L 178 44","fill":"none","stroke":"#1F1F1F","stroke-width":12,"stroke-linecap":"butt","stroke-linejoin":"miter"}],["rect",{"x":24,"y":76,"width":68,"height":40,"rx":12,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["path",{"d":"M 68 76 H 80 A 12 12 0 0 1 92 88 V 104 A 12 12 0 0 1 80 116 H 68 A 5 5 0 0 1 63 111 V 81 A 5 5 0 0 1 68 76 Z","fill":"#1F1F1F"}]]],["rect",{"x":108,"y":54,"width":68,"height":66,"rx":14,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["rect",{"x":136,"y":68,"width":32,"height":36,"rx":7,"fill":"#1F1F1F"}]]],["path",{"d":"M 78 162 Q 118 166 144 142","fill":"none","stroke":"#1F1F1F","stroke-width":13,"stroke-linecap":"butt"}]]]]},
  {"id":"blocks/zen-bliss","slug":"zen-bliss","name":"Zen Bliss","nodes":[["rect",{"width":200,"height":200,"rx":28,"fill":"__BG__"}],["g",{},[["rect",{"x":20,"y":34,"width":78,"height":82,"rx":16,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["path",{"d":"M 33 92 A 26 28 0 0 1 85 92","fill":"none","stroke":"#1F1F1F","stroke-width":14,"stroke-linecap":"butt"}]]],["rect",{"x":112,"y":48,"width":66,"height":68,"rx":15,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["path",{"d":"M 124 96 A 21 22 0 0 1 166 96","fill":"none","stroke":"#1F1F1F","stroke-width":14,"stroke-linecap":"butt"}]]],["path",{"d":"M 76 150 Q 100 168 124 150","fill":"none","stroke":"#1F1F1F","stroke-width":13,"stroke-linecap":"butt"}]]]]},
  {"id":"blocks/shy-glance","slug":"shy-glance","name":"Shy Glance","nodes":[["rect",{"width":200,"height":200,"rx":28,"fill":"__BG__"}],["g",{},[["g",{"class":"wf-eye"},[["rect",{"x":22,"y":34,"width":72,"height":90,"rx":15,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["rect",{"x":25,"y":76,"width":34,"height":42,"rx":7,"fill":"#1F1F1F"}]]]]],["g",{"class":"wf-eye"},[["rect",{"x":108,"y":46,"width":66,"height":78,"rx":14,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["rect",{"x":111,"y":82,"width":30,"height":36,"rx":7,"fill":"#1F1F1F"}]]]]],["path",{"d":"M 40 154 Q 60 166 80 154","fill":"none","stroke":"#1F1F1F","stroke-width":12,"stroke-linecap":"butt"}]]]]},
  {"id":"blocks/wink-swagger","slug":"wink-swagger","name":"Wink Swagger","nodes":[["rect",{"width":200,"height":200,"rx":28,"fill":"__BG__"}],["g",{},[["rect",{"x":22,"y":30,"width":70,"height":96,"rx":15,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["rect",{"x":35,"y":62,"width":46,"height":48,"rx":9,"fill":"#1F1F1F"}]]],["g",{"class":"wf-eye"},[["rect",{"x":108,"y":56,"width":68,"height":44,"rx":12,"fill":"#FAFAFA"}],["rect",{"x":119,"y":70,"width":46,"height":16,"rx":3,"fill":"#1F1F1F","transform":"rotate(-12 142 78)"}]]],["path",{"d":"M 64 152 L 154 132 C 148 168, 96 180, 64 152 Z","fill":"#1F1F1F"}]]]]},
  {"id":"blocks/cheeky-bleb","slug":"cheeky-bleb","name":"Cheeky Bleb","nodes":[["rect",{"width":200,"height":200,"rx":28,"fill":"__BG__"}],["g",{},[["g",{"class":"wf-eye"},[["rect",{"x":22,"y":24,"width":72,"height":82,"rx":15,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["rect",{"x":44,"y":32,"width":44,"height":44,"rx":9,"fill":"#1F1F1F"}]]]]],["g",{"class":"wf-eye"},[["rect",{"x":110,"y":38,"width":66,"height":68,"rx":14,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["rect",{"x":132,"y":44,"width":38,"height":38,"rx":8,"fill":"#1F1F1F"}]]]]],["path",{"d":"M 38 134 Q 96 164 162 118","fill":"none","stroke":"#1F1F1F","stroke-width":12,"stroke-linecap":"butt"}],["path",{"d":"M 92 146 L 112 145 L 118 164 A 13 13 0 0 1 93 166 Z","fill":"#1F1F1F"}]]]]},
  {"id":"blocks/ecstatic-pop","slug":"ecstatic-pop","name":"Ecstatic Pop","nodes":[["rect",{"width":200,"height":200,"rx":28,"fill":"__BG__"}],["g",{},[["rect",{"x":20,"y":20,"width":74,"height":84,"rx":16,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["rect",{"x":34,"y":28,"width":46,"height":44,"rx":9,"fill":"#1F1F1F"}]]],["rect",{"x":110,"y":32,"width":68,"height":74,"rx":15,"fill":"#FAFAFA"}],["g",{"data-wf-track":"pupil"},[["rect",{"x":122,"y":40,"width":42,"height":40,"rx":8,"fill":"#1F1F1F"}]]],["g",{},[["path",{"d":"M 42 126 H 158 C 156 168, 130 178, 100 178 C 70 178, 44 168, 42 126 Z","fill":"#1F1F1F"}],["path",{"d":"M 66 126 H 134 V 140 A 4 4 0 0 1 130 144 H 70 A 4 4 0 0 1 66 140 Z","fill":"#FAFAFA"}]]]]]]},
];
const DOODLES = [
  {"id":"doodles/smirking","slug":"smirking","name":"Smirking","nodes":[["rect",{"width":100,"height":100,"rx":50,"fill":"__BG__"}],["g",{"data-wf-track":"face"},[["g",{"transform":"translate(-6.882 -7.392) scale(1.14)"},[["g",{"class":"wf-eye"},[["path",{"fill":"none","stroke":"__INK__","stroke-width":3.5,"stroke-linejoin":"round","stroke-linecap":"round","d":"M31.1 47.5C33.5 44.3 37.5 43.2 41 45.1M34.8 46.6L35.8 49.6"}]]],["g",{"class":"wf-eye"},[["path",{"fill":"none","stroke":"__INK__","stroke-width":3.5,"stroke-linejoin":"round","stroke-linecap":"round","d":"M55.7 43.4Q59.9 39 66.9 41.1M59.2 42.5L60.1 45.5"}]]],["g",{},[["path",{"fill":"none","stroke":"__INK__","stroke-width":3.8,"stroke-linejoin":"round","stroke-linecap":"round","d":"M48 43C48.5 45.3 49.1 48.8 47.8 50.6C46.8 52 43.7 53.2 45.1 56Q45.8 57.6 48.9 57.5"}]]],["g",{},[["path",{"fill":"none","stroke":"__INK__","stroke-width":3.7,"stroke-linejoin":"round","stroke-linecap":"round","d":"M48.3 64.9C55.3 63.1 65.2 60.3 65.8 54Q65.9 52.7 65.7 51.4"}]]]]]]]]},
  {"id":"doodles/sunglasses","slug":"sunglasses","name":"Sunglasses","nodes":[["rect",{"width":100,"height":100,"rx":50,"fill":"__BG__"}],["g",{"data-wf-track":"face"},[["g",{"transform":"translate(-2.011 -2.303) scale(1.04)"},[["g",{},[["path",{"fill":"__INK__","fill-rule":"evenodd","d":"M10.2 41.4L89.9 41.8L89.1 46.3L85.8 46.7L85.1 51.9L79.7 53L79.3 56.9L64.9 56.5L64.8 52.9L59.6 52L59.6 47.5L55.4 46.3L45.2 46.2L41.1 47.6L40.9 52L35.2 53.2L34.9 56.8L19.5 56.5L19.3 52.6L14.5 51.6L14.4 47.3L9.7 46.9Z"}]]],["g",{},[["path",{"fill":"none","stroke":"__INK__","stroke-width":3.7,"stroke-linejoin":"round","stroke-linecap":"round","d":"M49.5 41.7C50.3 44.4 51.6 46.7 49.8 48.1C47.9 49.7 45 50.3 45.1 52.4Q45.1 54.1 47.2 54.8"}]]],["g",{},[["path",{"fill":"none","stroke":"__INK__","stroke-width":3.85,"stroke-linejoin":"round","stroke-linecap":"round","d":"M40.6 63.6Q50.4 60.4 61.4 57.2C66.7 64.4 60.1 72.9 52.4 73.2C46.2 73.5 41.6 70.2 40.6 63.6Z"}]]]]]]]]},
  {"id":"doodles/squealing","slug":"squealing","name":"Squealing","nodes":[["rect",{"width":100,"height":100,"rx":50,"fill":"__BG__"}],["g",{"data-wf-track":"face"},[["g",{"transform":"translate(-4 -4.417) scale(1.08)"},[["g",{"class":"wf-eye"},[["path",{"fill":"none","stroke":"__INK__","stroke-width":3.55,"stroke-linejoin":"round","stroke-linecap":"round","d":"M29.1 42.5Q33.6 43.8 39 47.4M62.5 48.8Q69.2 47.2 74.2 44.1"}]]],["g",{},[["path",{"fill":"none","stroke":"__INK__","stroke-width":3.55,"stroke-linejoin":"round","stroke-linecap":"round","d":"M52.5 44.2C54.7 49 53.2 50.9 51.4 52.7Q50 54 51 56.2"}]]],["g",{},[["path",{"fill":"none","stroke":"__INK__","stroke-width":2.65,"stroke-linejoin":"round","stroke-linecap":"round","d":"M21.4 50.4L18.2 57.7M27 51.8L24.8 57.3M72.8 52.2L70.9 57.6M78.9 51.1L76.7 58.2"}]]],["g",{},[["path",{"fill":"none","stroke":"__INK__","stroke-width":3.55,"stroke-linejoin":"round","stroke-linecap":"round","d":"M30.4 64.5C35.4 59.5 37.3 64.2 42.3 66.8C47.8 69.6 51.9 61.5 57.7 63.2C62.1 64.5 65.4 70.7 71.1 63.6"}]]]]]]]]},
  {"id":"doodles/shy","slug":"shy","name":"Shy","nodes":[["rect",{"width":100,"height":100,"rx":50,"fill":"__BG__"}],["g",{"data-wf-track":"face"},[["g",{"transform":"translate(-10.367 -8.893) scale(1.15)"},[["g",{"class":"wf-eye"},[["path",{"fill":"__INK__","fill-rule":"evenodd","d":"M58.37 46.90C58.98 46.68 60.33 47.35 60.75 48.01C61.18 48.68 60.98 49.94 60.92 50.89C60.86 51.83 60.73 52.85 60.39 53.68C60.04 54.52 59.5 55.72 58.85 55.91C58.21 56.1 56.88 55.46 56.51 54.82C56.14 54.19 56.53 53.04 56.63 52.12C56.73 51.2 56.81 50.18 57.1 49.31C57.39 48.44 57.76 47.12 58.37 46.90ZM80.21 51.27C80.84 51.22 81.91 52.14 82.19 52.86C82.46 53.59 82.03 54.71 81.86 55.63C81.69 56.54 81.56 57.56 81.15 58.34C80.74 59.13 80.02 60.28 79.39 60.33C78.75 60.38 77.61 59.4 77.35 58.67C77.09 57.93 77.64 56.84 77.82 55.93C77.99 55.01 78.01 53.96 78.41 53.19C78.81 52.41 79.58 51.33 80.21 51.27Z"}]]],["g",{},[["path",{"fill":"__INK__","fill-rule":"evenodd","d":"M69.84 50.18C70.50 50.07 71.69 50.92 72.04 51.59C72.40 52.27 71.82 53.38 71.95 54.23C72.08 55.08 72.47 55.88 72.81 56.70C73.16 57.52 73.93 58.31 74.02 59.17C74.10 60.02 73.76 61.04 73.32 61.82C72.88 62.6 72.13 63.35 71.37 63.83C70.61 64.32 69.61 64.73 68.76 64.73C67.91 64.72 66.61 64.36 66.27 63.81C65.94 63.25 66.26 62.02 66.73 61.41C67.21 60.79 68.89 60.68 69.12 60.09C69.36 59.5 68.34 58.71 68.16 57.88C67.97 57.04 68.04 56.02 68.02 55.09C68.01 54.15 67.76 53.1 68.06 52.28C68.36 51.47 69.17 50.3 69.84 50.18Z"}]]],["g",{},[["path",{"fill":"__INK__","fill-rule":"evenodd","d":"M58.37 64.93C58.89 64.55 60.25 64.82 61.06 65.16C61.86 65.5 62.39 66.53 63.19 66.97C63.98 67.4 64.95 67.67 65.84 67.75C66.73 67.84 67.67 67.36 68.52 67.49C69.37 67.62 70.66 67.96 70.96 68.53C71.25 69.1 70.84 70.37 70.3 70.92C69.76 71.47 68.61 71.7 67.71 71.85C66.81 71.99 65.8 71.98 64.9 71.81C63.99 71.65 63.11 71.27 62.28 70.87C61.44 70.48 60.61 70.02 59.88 69.44C59.16 68.87 58.18 68.18 57.92 67.43C57.67 66.68 57.85 65.3 58.37 64.93Z"}]]]]]]]]},
  {"id":"doodles/blissful","slug":"blissful","name":"Blissful","nodes":[["rect",{"width":100,"height":100,"rx":50,"fill":"__BG__"}],["g",{"data-wf-track":"face"},[["g",{"transform":"translate(-6.922 -6.883) scale(1.14)"},[["g",{},[["path",{"fill":"__INK__","fill-rule":"evenodd","d":"M49.07 39.31C49.65 38.97 51.37 39.49 51.81 40.12C52.24 40.74 51.8 42.06 51.67 43.04C51.54 44.02 51.22 45.01 51.03 46.01C50.84 47 51.01 48.32 50.52 49.01C50.03 49.7 48.81 50.35 48.1 50.15C47.39 49.94 46.4 48.64 46.24 47.76C46.08 46.89 46.78 45.84 47.12 44.90C47.47 43.97 48 43.09 48.33 42.16C48.65 41.22 48.49 39.65 49.07 39.31Z"}]]],["g",{"class":"wf-eye"},[["path",{"fill":"__INK__","fill-rule":"evenodd","d":"M37.36 40.42C38.28 40.25 39.75 40.31 40.21 40.77C40.66 41.23 40.54 42.56 40.09 43.19C39.63 43.82 38.35 44.08 37.49 44.57C36.63 45.06 35.71 45.51 34.93 46.12C34.15 46.73 33.62 47.88 32.78 48.24C31.95 48.6 30.38 48.72 29.92 48.27C29.47 47.83 29.67 46.34 30.06 45.56C30.45 44.77 31.49 44.17 32.26 43.55C33.02 42.92 33.82 42.31 34.67 41.79C35.52 41.27 36.44 40.59 37.36 40.42ZM61.33 40.43C61.93 40.2 63.02 41.04 63.82 41.52C64.62 42 65.47 42.62 66.15 43.30C66.84 43.99 67.38 44.83 67.93 45.64C68.48 46.44 69.35 47.27 69.47 48.12C69.58 48.96 69.16 50.49 68.61 50.71C68.06 50.92 66.87 50.04 66.16 49.44C65.46 48.84 65.03 47.84 64.38 47.10C63.74 46.37 62.98 45.71 62.29 45.01C61.60 44.3 60.39 43.64 60.23 42.87C60.07 42.11 60.73 40.65 61.33 40.43Z"}]]],["g",{},[["path",{"fill":"__INK__","fill-rule":"evenodd","d":"M59.10 49.91C59.78 49.85 60.92 50.82 61.11 51.53C61.30 52.25 60.73 53.43 60.24 54.22C59.75 55 58.95 55.69 58.17 56.24C57.39 56.79 56.45 57.13 55.57 57.53C54.70 57.92 53.83 58.36 52.92 58.62C52.01 58.89 51.04 59.09 50.11 59.10C49.17 59.12 48.24 58.88 47.31 58.73C46.37 58.57 45.4 58.45 44.51 58.16C43.61 57.87 42.46 57.59 41.92 56.96C41.38 56.33 40.94 54.87 41.27 54.36C41.59 53.85 42.98 53.8 43.86 53.90C44.74 54 45.62 54.72 46.54 54.95C47.46 55.18 48.44 55.32 49.38 55.30C50.32 55.27 51.26 55.03 52.18 54.80C53.11 54.58 54.12 54.41 54.92 53.93C55.73 53.45 56.31 52.58 57 51.91C57.70 51.24 58.41 49.97 59.1 49.91Z"}]]]]]]]]},
  {"id":"doodles/grimacing","slug":"grimacing","name":"Grimacing","nodes":[["rect",{"width":100,"height":100,"rx":50,"fill":"__BG__"}],["g",{"data-wf-track":"face"},[["g",{"transform":"translate(-4.308 -4.86) scale(1.09)"},[["g",{},[["path",{"fill":"__INK__","fill-rule":"evenodd","d":"M44.57 39.52C45.13 39.37 46.29 40.21 46.71 40.87C47.12 41.53 47.16 42.65 47.07 43.48C46.97 44.32 46.41 45.1 46.13 45.87C45.86 46.64 45.76 47.38 45.44 48.13C45.12 48.88 44.78 50.21 44.22 50.36C43.67 50.5 42.59 49.64 42.09 49.00C41.60 48.36 41.17 47.31 41.23 46.51C41.30 45.71 42.15 44.97 42.5 44.18C42.85 43.39 42.99 42.53 43.34 41.75C43.69 40.98 44.01 39.67 44.57 39.52Z"}]]],["g",{"class":"wf-eye"},[["path",{"fill":"__INK__","fill-rule":"evenodd","d":"M57.89 41.65C58.51 41.59 59.8 42.7 59.81 43.29C59.83 43.88 58.61 45.12 58 45.18C57.38 45.23 56.16 44.19 56.14 43.60C56.12 43.01 57.28 41.7 57.89 41.65ZM30.19 43.78C30.71 43.53 32.27 43.93 32.54 44.41C32.80 44.9 32.3 46.44 31.77 46.69C31.25 46.94 29.66 46.39 29.39 45.91C29.13 45.42 29.66 44.03 30.19 43.78Z"}]]],["g",{},[["path",{"fill":"__INK__","fill-rule":"evenodd","d":"M24.1 60.8C27.3 55.3 36.7 53.1 47 52.1C58.7 51.1 67.4 51.5 71 55.4C74.4 59.8 71.1 64.3 65.8 65.4C57.7 67 42.4 68.5 31.3 69C24.2 69.3 21.4 65.4 24.1 60.8ZM26.9 62.6C26 64.6 27.3 65.6 30.7 65.4L35.1 65.2L34.3 58.9C30.1 59.7 27.9 61.1 26.9 62.6ZM37.2 58L38.3 65L47.1 64.5L46.3 55.9C43.2 56.2 40 57 37.2 58ZM49.4 55.6L50.3 64.2L59.5 63.1L58.1 55.4C55.3 55.3 52.4 55.4 49.4 55.6ZM61.3 55.6L62.6 62.7C67 62.2 69.6 60.9 68.7 58.6C67.9 56.9 65.5 55.9 61.3 55.6Z"}]]]]]]]]},
  {"id":"doodles/sulking","slug":"sulking","name":"Sulking","nodes":[["rect",{"width":100,"height":100,"rx":50,"fill":"__BG__"}],["g",{"data-wf-track":"face"},[["g",{"transform":"translate(-4.55 -7.166) scale(1.12)"},[["g",{"class":"wf-eye"},[["path",{"fill":"none","stroke":"__INK__","stroke-width":3.75,"stroke-linejoin":"round","stroke-linecap":"round","d":"M18.3 42.7Q22.3 46.9 25.2 52"}]]],["g",{"class":"wf-eye"},[["path",{"fill":"none","stroke":"__INK__","stroke-width":3.75,"stroke-linejoin":"round","stroke-linecap":"round","d":"M41 53.9Q45.5 49.9 52.6 44.7"}]]],["g",{},[["path",{"fill":"none","stroke":"__INK__","stroke-width":3.7,"stroke-linejoin":"round","stroke-linecap":"round","d":"M34.7 44.7C36.1 50.7 34.7 53.3 32.5 56.3C30.7 58.8 30 62.2 32.1 63.9"}]]],["g",{},[["path",{"fill":"none","stroke":"__INK__","stroke-width":4,"stroke-linejoin":"round","stroke-linecap":"round","d":"M30.3 75.9C30.3 68.3 35.8 66 43.3 66.9Q49 67.1 55.5 68.7"}]]]]]]]]},
  {"id":"doodles/frustrated","slug":"frustrated","name":"Frustrated","nodes":[["rect",{"width":100,"height":100,"rx":50,"fill":"__BG__"}],["g",{"data-wf-track":"face"},[["g",{"transform":"translate(-6.352 -6.576) scale(1.12)"},[["g",{},[["path",{"fill":"__INK__","fill-rule":"evenodd","d":"M36.1 39.7C40.1 43.1 44.5 45.2 49.5 44.6C46.1 40.4 49 35.6 53.2 35.9C57.5 36.1 59 40.6 56.5 45C61.5 46 65.4 44.8 68.9 42.3C71.1 40.7 73.3 43.4 71.4 45.1C66 49.5 59.9 49.6 53.8 48C46.6 50.1 39.2 47.8 33.9 42.8C32.2 41.1 34.1 38.2 36.1 39.7ZM50.6 41.1C50.5 42.3 51.5 43.5 52.7 44C53.9 43.2 54.8 41.9 54.5 40.7C54.2 38.8 50.7 39.1 50.6 41.1Z"}]]],["g",{"class":"wf-eye"},[["path",{"fill":"none","stroke":"__INK__","stroke-width":3.6,"stroke-linejoin":"round","stroke-linecap":"round","d":"M42 51.7Q42.3 53.2 42 55.6M60.2 52.5Q60.7 54.2 60.2 56.4"}]]],["g",{},[["path",{"fill":"none","stroke":"__INK__","stroke-width":3.5,"stroke-linejoin":"round","stroke-linecap":"round","d":"M51.7 52.2C52 55.4 52.1 57.4 50.5 58.4S48.5 61.3 50.5 63.1"}]]],["g",{},[["path",{"fill":"none","stroke":"__INK__","stroke-width":3.7,"stroke-linejoin":"round","stroke-linecap":"round","d":"M46.1 70.9C48.6 65.9 57.4 65.2 60.3 69.4"}]]]]]]]]},
];

function hashSeed(input) {
  const s = String(input);
  let hash = 2166136261;
  for (let i = 0; i < s.length; i++) {
    hash ^= s.charCodeAt(i);
    hash = Math.imul(hash, 16777619);
  }
  return hash >>> 0;
}

function normalizeHandle(handle) {
  if (handle === null || handle === undefined) return '?';
  const cleaned = String(handle).trim().replace(/^@+/, '').trim();
  return cleaned || '?';
}

function avatarPackForKind(kind) {
  return kind && !['owner', 'member'].includes(kind) ? 'blocks' : 'doodles';
}

function parseHexRgb(color) {
  if (typeof color !== 'string') return null;
  const raw = color.trim();
  const short = /^#?([0-9a-f]{3})$/i.exec(raw);
  if (short) {
    const [r, g, b] = short[1];
    return [parseInt(r + r, 16), parseInt(g + g, 16), parseInt(b + b, 16)];
  }
  const full = /^#?([0-9a-f]{6})$/i.exec(raw);
  if (!full) return null;
  const n = parseInt(full[1], 16);
  return [(n >> 16) & 255, (n >> 8) & 255, n & 255];
}

function srgbToLinear(c) {
  const s = c / 255;
  return s <= 0.03928 ? s / 12.92 : Math.pow((s + 0.055) / 1.055, 2.4);
}

function relativeLuminance(color) {
  const rgb = parseHexRgb(color);
  if (!rgb) return null;
  return 0.2126 * srgbToLinear(rgb[0]) + 0.7152 * srgbToLinear(rgb[1]) + 0.0722 * srgbToLinear(rgb[2]);
}

function pickContrastInk(bgColor) {
  const lum = relativeLuminance(bgColor);
  if (lum === null) return '#22204F';
  return lum < 0.22 ? '#FAF9F5' : '#22204F';
}

function resolveAvatarSpec(handle, kind) {
  const clean = normalizeHandle(handle);
  const pack = avatarPackForKind(kind);
  const pool = pack === 'blocks' ? BLOCKS : DOODLES;
  const palette = pack === 'blocks' ? AGENT_PALETTE : HUMAN_PALETTE;
  const item = pool[hashSeed(clean) % pool.length];
  const bg = palette[hashSeed(`${clean}::wf-color`) % palette.length];
  const ink = pickContrastInk(bg);
  const viewBox = pack === 'blocks' ? '0 0 200 200' : '0 0 100 100';
  return { handle: clean, pack, id: item.id, slug: item.slug, name: item.name, viewBox, bg, ink, nodes: item.nodes };
}

function appendSvgNode(doc, parent, node, bg, ink, depth = 0) {
  if (depth > 8 || !Array.isArray(node)) return null;
  const [tag, attrs, children] = node;
  if (!ALLOWED_TAGS.has(tag)) return null;
  const elem = doc.createElementNS(SVG_NS, tag);
  if (attrs) {
    for (const [k, v] of Object.entries(attrs)) {
      elem.setAttribute(k, String(v).replaceAll('__BG__', bg).replaceAll('__INK__', ink));
    }
  }
  if (Array.isArray(children)) {
    for (const child of children) appendSvgNode(doc, elem, child, bg, ink, depth + 1);
  }
  parent.appendChild(elem);
  return elem;
}

function buildAvatarElement(doc, handle, kind, cls) {
  const spec = resolveAvatarSpec(handle, kind);
  const span = doc.createElement('span');
  const classes = ['avatar', 'wf-avatar', `wf-${spec.pack}`];
  if (cls) classes.push(cls);
  span.className = classes.join(' ');
  span.setAttribute('data-wf-id', spec.id);
  span.setAttribute('data-wf-pack', spec.pack);
  span.setAttribute('data-wf-handle', spec.handle);
  span.setAttribute('aria-hidden', 'true');
  appendSvgNode(doc, span, ['svg', {
    viewBox: spec.viewBox,
    class: 'wf-svg',
    'aria-hidden': 'true',
    focusable: 'false',
  }, spec.nodes], spec.bg, spec.ink);
  return span;
}

function clamp(v, lo, hi) {
  return Math.max(lo, Math.min(hi, v));
}

function computeTrackTransform(pack, rect, clientX, clientY) {
  if (!rect || rect.width <= 0 || rect.height <= 0) return '';
  const dx = clientX - (rect.left + rect.width / 2);
  const dy = clientY - (rect.top + rect.height / 2);
  const dist = Math.hypot(dx, dy);
  if (dist === 0) return '';
  const falloff = Math.min(1, dist / 240);
  const nx = clamp((dx / dist) * falloff, -1, 1);
  const ny = clamp((dy / dist) * falloff, -1, 1);
  if (pack === 'blocks') {
    return `translate(${(nx * 7.5).toFixed(2)} ${(ny * 6.5).toFixed(2)})`;
  }
  return `translate(${(nx * 2.4).toFixed(2)} ${(ny * 2.0).toFixed(2)}) rotate(${(nx * 5.5).toFixed(2)} 50 50)`;
}

function applyAvatarTracking(doc, clientX, clientY) {
  const avatars = doc.querySelectorAll('.wf-avatar');
  const limit = Math.min(avatars.length, MAX_TRACKED);
  for (let i = 0; i < limit; i++) {
    const el = avatars[i];
    const t = computeTrackTransform(el.getAttribute('data-wf-pack'), el.getBoundingClientRect(), clientX, clientY);
    for (const node of el.querySelectorAll('[data-wf-track]')) {
      if (t) node.setAttribute('transform', t);
      else node.removeAttribute('transform');
    }
  }
}

function resetAvatarTracking(doc) {
  const avatars = doc.querySelectorAll('.wf-avatar');
  const limit = Math.min(avatars.length, MAX_TRACKED);
  for (let i = 0; i < limit; i++) {
    for (const node of avatars[i].querySelectorAll('[data-wf-track]')) {
      node.removeAttribute('transform');
    }
  }
}

function prefersReducedMotion(win) {
  return Boolean(win && typeof win.matchMedia === 'function' && win.matchMedia('(prefers-reduced-motion: reduce)').matches);
}

function bindAvatarTracking(doc, win) {
  let rafId = 0;
  let lastX = 0;
  let lastY = 0;
  const onReset = () => {
    if (rafId) { win.cancelAnimationFrame(rafId); rafId = 0; }
    resetAvatarTracking(doc);
  };
  const onMove = (ev) => {
    if (prefersReducedMotion(win)) { onReset(); return; }
    lastX = ev.clientX;
    lastY = ev.clientY;
    if (!rafId) {
      rafId = win.requestAnimationFrame(() => {
        rafId = 0;
        applyAvatarTracking(doc, lastX, lastY);
      });
    }
  };
  doc.addEventListener('pointermove', onMove, { passive: true });
  const root = doc.documentElement;
  if (root) root.addEventListener('pointerleave', onReset, { passive: true });
  win.addEventListener('blur', onReset);
  return () => {
    onReset();
    doc.removeEventListener('pointermove', onMove);
    if (root) root.removeEventListener('pointerleave', onReset);
    win.removeEventListener('blur', onReset);
  };
}

if (typeof module !== 'undefined') {
  module.exports = {
    SVG_NS, ALLOWED_TAGS, MAX_TRACKED, AGENT_PALETTE, HUMAN_PALETTE, BLOCKS, DOODLES,
    hashSeed, normalizeHandle, avatarPackForKind, relativeLuminance, pickContrastInk,
    resolveAvatarSpec, appendSvgNode, buildAvatarElement, computeTrackTransform,
    applyAvatarTracking, resetAvatarTracking, prefersReducedMotion, bindAvatarTracking,
  };
}
