(ns sample.bare
  (:require [sample.wrapper] sample.source-lib [sample.source-lib]))

(prn [(sample.wrapper/transform 40)
      (sample.source-lib/step 41)
      (sample.source-lib/another 41)])
