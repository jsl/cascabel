N="#14274E"; A="#F4B03F"; T="#D6562B"
svg=f'''<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 512 512" role="img" aria-label="Cascabel logo: a cannon firing, with the cascabel, the knob at its breech, picked out in amber">
<g transform="translate(118 350) rotate(-27)">
  <!-- cascabel: neck and knob -->
  <path d="M-4,-13 L-30,-9 L-30,9 L-4,13 Z" fill="{T}"/>
  <circle cx="-48" cy="0" r="25" fill="{A}"/>
  <!-- breech and barrel -->
  <path d="M22,-50 Q-6,-50 -6,0 Q-6,50 22,50 L262,33 L262,-33 Z" fill="{N}"/>
  <!-- reinforce rings -->
  <rect x="34" y="-55" width="16" height="110" rx="5" fill="{N}"/>
  <rect x="118" y="-48" width="13" height="96" rx="5" fill="{N}"/>
  <rect x="196" y="-42" width="11" height="84" rx="5" fill="{N}"/>
  <!-- muzzle swell -->
  <path d="M250,-34 L276,-45 Q286,-45 286,-35 L286,35 Q286,45 276,45 L250,34 Z" fill="{N}"/>
  <!-- trunnion -->
  <circle cx="124" cy="0" r="19" fill="#fff"/><circle cx="124" cy="0" r="11" fill="{N}"/>
  <!-- blast -->
  <path d="M296,-30 L334,-52 L318,-18 Z" fill="{A}"/>
  <path d="M296,30 L334,52 L318,18 Z" fill="{A}"/>
  <path d="M300,-10 L356,0 L300,10 Z" fill="{T}"/>
  <!-- ball and speed lines -->
  <circle cx="408" cy="0" r="20" fill="{N}"/>
  <rect x="352" y="-17" width="26" height="6" rx="3" fill="{N}"/>
  <rect x="340" y="11" width="34" height="6" rx="3" fill="{N}"/>
</g>
</svg>'''
open('cannon.svg','w').write(svg)
