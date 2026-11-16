# sapayoa

Sapayoa downloads public mass-spectrometry datasets from MassIVE and Zenodo using their DOI (a permanent dataset identifier). It keeps a record of the files it fetched so you can check them later. Downloading makes source files available; it does not identify chemicals in a sample.

The name refers to the sapayoa (*[Sapayoa aenigma](https://www.catalogueoflife.org/data/taxon/6XJVW)*; [Wikidata](https://www.wikidata.org/wiki/Q1090032)), a small bird native to Central and South America.

[![Sapayoa perched on a branch in Nusagandi, Panama](https://thumb.wikimedia.org/wikipedia/commons/thumb/f/fb/Sapayoa_aenigma%2C_Nusagandi%2C_Panama_%28cropped%29.jpg/500px-Sapayoa_aenigma%2C_Nusagandi%2C_Panama_%28cropped%29.jpg)](https://commons.wikimedia.org/wiki/File:Sapayoa_aenigma,_Nusagandi,_Panama_(cropped).jpg)
Photo by Jan Axel, cropped by Kersti Nebelsiek; [CC BY 3.0](https://creativecommons.org/licenses/by/3.0/) ([Wikimedia Commons source](https://commons.wikimedia.org/wiki/File:Sapayoa_aenigma,_Nusagandi,_Panama_(cropped).jpg)).

## In the flock

Sapayoa brings datasets into the flock. Machaca can then check sample metadata against the downloaded raw mass-spectrometry files after an archive has been extracted; later tools process and search the spectra.

## Start here

For a small example, follow [Mato's Zenodo toy-dataset walkthrough](../mato/TECHNICAL.md#example-download-the-zenodo-toy-dataset-and-export-a-kg). Before fetching anything yourself, read the [technical guide](TECHNICAL.md): the MassIVE example is approximately **367 GB**, requires an explicit size decision, and should be stored outside this crate.

## Learn more

The [technical guide](TECHNICAL.md) covers MassIVE and Zenodo downloads, checksums, safe restarts, source limitations, and exact commands.
