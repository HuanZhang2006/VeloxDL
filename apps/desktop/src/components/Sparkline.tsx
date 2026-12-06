interface SparklineProps {
  data: number[];
  height?: number;
}

export function Sparkline({ data, height = 28 }: SparklineProps) {
  const width = 160;
  const max = Math.max(...data, 1);
  const step = data.length > 1 ? width / (data.length - 1) : width;

  const points = data.map((val, idx) => {
    const x = idx * step;
    const ratio = val / max;
    const y = height - 2 - ratio * (height - 5);
    return `${x.toFixed(1)},${y.toFixed(1)}`;
  });

  const polyline = points.join(" ");
  const area = `0,${height} ${polyline} ${width},${height}`;

  return (
    <svg
      viewBox={`0 0 ${width} ${height}`}
      className="w-full overflow-visible"
      style={{ height }}
      aria-hidden="true"
    >
      <defs>
        <linearGradient id="velox-spark-fill" x1="0" y1="0" x2="0" y2="1">
          <stop offset="0%" stopColor="#6366F1" stopOpacity="0.28" />
          <stop offset="100%" stopColor="#6366F1" stopOpacity="0.0" />
        </linearGradient>
      </defs>
      <polygon points={area} fill="url(#velox-spark-fill)" />
      <polyline
        fill="none"
        stroke="#6366F1"
        strokeWidth="1.5"
        strokeLinecap="round"
        strokeLinejoin="round"
        points={polyline}
      />
    </svg>
  );
}
