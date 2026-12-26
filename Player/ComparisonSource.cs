namespace StemComparison;

public sealed record ComparisonTrack(string Label, string Path, string? PreviewPath = null);

public sealed record ComparisonSource(string Name, ComparisonTrack Input, IReadOnlyList<ComparisonTrack> Tracks)
{
    public static IReadOnlyList<(string Id, string Label)> Stems { get; } =
        Array.AsReadOnly(new (string, string)[] {
            ("vocals","Vocals"), ("drums","Drums"), ("bass","Bass"), ("piano","Piano"),
            ("ac_guitar","Acoustic guitar"), ("e_guitar","Electric guitar"),
            ("wind","Wind instruments"), ("pitched_perc","Pitched percussion"),
            ("keys","Keys"), ("sitar","Sitar"), ("sfx","Sound effects"), ("strings","Strings")
        });

    public static ComparisonSource DeFormer(string name, string input, IReadOnlyDictionary<string,string> files)
    {
        foreach (var key in files.Keys)
            if (!Stems.Any(s => s.Id == key)) throw new ArgumentException($"Unknown stem '{key}'.");
        return new(name, new("Input reference", input), Stems.Where(s => files.ContainsKey(s.Id))
            .Select(s => new ComparisonTrack(s.Label, files[s.Id])).ToArray());
    }
    public override string ToString() => Name;
}
