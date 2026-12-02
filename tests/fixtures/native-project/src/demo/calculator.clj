(ns demo.calculator
  (:require [demo.base-math :as math]))

(defn make-adder [start]
  (fn [value] (math/plus start value)))

(defn result-key [] ::math/result)
